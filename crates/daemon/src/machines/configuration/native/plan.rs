use super::{AgentFolder, Harness, Profiles, Settings, SkillChange, SkillPlan, SkillSelection, source};
use crate::machines::personal_skills::{Discovery, header};
use serde::Deserialize;
use std::collections::BTreeMap;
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
    ) -> io::Result<SkillPlan> {
        if self.enabled.contains(harness.id()) {
            return Err(io::Error::other("Turn off Lithium-only delivery for this harness before linking skills."));
        }
        let library = Path::new(&folder.path);
        source::resolve(&folder.path, home)?;
        let index = profiles.discover(harness);
        let destination = source::projected(&index.destination)?;
        if destination.try_exists()? && !destination.is_dir() {
            return Err(io::Error::other(format!("Expected a skill folder at {}", destination.display())));
        }
        let managed = self.native_skills.get(&harness);
        if managed.is_some_and(|old| old.destination != destination) {
            return Err(io::Error::other(
                "The harness location changed. Stop managing it and review the new location.",
            ));
        }
        let skills = library.join("skills");
        let private = home.canonicalize()?;
        let shared = index.shared_paths(&destination)?;
        let restriction = if destination.starts_with(&private)
            || destination.starts_with(&skills)
            || destination.starts_with(library.join("docs"))
            || library.starts_with(&destination)
        {
            Some("The native location overlaps the library or Lithium’s private files.".to_owned())
        } else {
            shared.get(&destination).cloned()
        };
        let disabled = if harness == Harness::Codex { disabled_skills(&profiles.codex)? } else { Vec::new() };
        let mut changes = BTreeMap::new();
        let mut names = BTreeMap::<String, Vec<String>>::new();
        for name in &folder.skills {
            let target = skills.join(name);
            let owned = managed.is_some_and(|s| s.owns(name, &target));
            if !selection.includes(name) {
                if owned {
                    let change = match &restriction {
                        Some(reason) => SkillChange::Blocked(reason.clone()),
                        None => SkillChange::Remove,
                    };
                    changes.insert(name.clone(), change);
                } else if let Some(entry) = index.entries.iter().find(|e| e.root == target) {
                    changes.insert(name.clone(), SkillChange::Existing(entry.path.display().to_string()));
                }
                continue;
            }
            let mut change = || -> io::Result<SkillChange> {
                let (declared, described) = header(&target)?;
                let native = declared.as_deref().unwrap_or(name);
                if native.contains(char::is_control) || name.contains(char::is_control) {
                    return Err(io::Error::other("Use a printable skill name."));
                }
                if harness == Harness::Claude
                    && (name.eq_ignore_ascii_case("synced") || name.eq_ignore_ascii_case("anthropic-skills"))
                {
                    return Err(io::Error::other("Reserved for provider-synchronized skills."));
                }
                if harness != Harness::Claude && (!described || native.chars().count() > 64) {
                    return Err(io::Error::other("Check the name and description in SKILL.md frontmatter."));
                }
                if harness == Harness::Antigravity && index.hidden.contains(name) {
                    return Err(io::Error::other("Excluded by Antigravity’s skills.json."));
                }
                let link = destination.join(name);
                if disabled.iter().any(|p| p == &target || p == &link || p.canonicalize().is_ok_and(|p| p == target)) {
                    return Err(io::Error::other("Disabled in Codex settings."));
                }
                if let Some(other) =
                    index.entries.iter().find(|e| e.root != target && e.name.eq_ignore_ascii_case(native))
                {
                    return Err(io::Error::other(format!("Another skill uses this name at {}", other.path.display())));
                }
                if !owned && let Some(existing) = index.entries.iter().find(|e| e.root == target) {
                    return Ok(SkillChange::Existing(existing.path.display().to_string()));
                }
                if let Some(reason) = restriction.as_ref().or_else(|| shared.get(&link)) {
                    return Err(io::Error::other(reason.clone()));
                }
                if !owned {
                    match link.symlink_metadata() {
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
        if let SkillSelection::Selected(selected) = &selection {
            for name in selected {
                if !folder.skills.contains(name) {
                    changes.insert(name.clone(), SkillChange::Blocked("Missing from the library.".into()));
                }
            }
        }
        let destination = destination.to_str().ok_or_else(|| io::Error::other("Use a UTF-8 harness path."))?.to_owned();
        Ok(SkillPlan { harness, selection, library: folder.path.clone(), destination, changes, problem: None })
    }
}

impl Discovery {
    // Creating a missing directory or link can bring a dangling alias in another harness to life.
    fn shared_paths(&self, destination: &Path) -> io::Result<BTreeMap<PathBuf, String>> {
        let mut shared = BTreeMap::new();
        if let Some(error) = &self.manifest_error {
            shared.insert(destination.to_owned(), error.clone());
        }
        for other in &self.other_roots {
            let root = future_path(other)?;
            if destination.starts_with(&root) || root.starts_with(destination) {
                shared.insert(destination.to_owned(), format!("Shared search path · {}", other.display()));
                continue;
            }
            if !other.try_exists()? || !other.is_dir() {
                continue;
            }
            for entry in fs::read_dir(other)? {
                let entry = entry?;
                if !entry.file_type()?.is_symlink() || entry.path().try_exists()? {
                    continue;
                }
                let path = future_path(&entry.path())?;
                if path.starts_with(destination) {
                    shared.insert(path, format!("Also linked from {}", entry.path().display()));
                }
            }
        }
        Ok(shared)
    }
}

// For comparison only. Creation requires all existing components to resolve normally.
fn future_path(path: &Path) -> io::Result<PathBuf> {
    let mut path = path.to_owned();
    for _ in 0..40 {
        let ancestor = source::existing_parent(&path)?;
        if !ancestor.is_symlink() {
            return source::projected(&path);
        }
        let target = ancestor.parent().unwrap().join(fs::read_link(ancestor)?);
        path = if ancestor == path { target } else { target.join(path.strip_prefix(ancestor).unwrap()) };
    }
    Err(io::Error::other("Cannot resolve the harness search path."))
}

// Codex can disable a skill by the manifest path in either the profile or the library.
fn disabled_skills(profile: &Path) -> io::Result<Vec<PathBuf>> {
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
