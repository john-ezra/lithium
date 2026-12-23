mod import;
mod instructions;
mod observed;
mod plan;
mod replacement;
mod uninstall;

use super::{Configuration, LinkId, Profiles, Settings, lock, source};
use crate::machines::Machines;
use lithium_protocol::configuration::{
    AgentFolder, Harness, InstructionChange, InstructionPlan, NativeSkills, SkillChange, SkillPlan, SkillSelection,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
pub(crate) use uninstall::UninstallLibrary;

#[derive(Clone, Copy, PartialEq)]
enum Install {
    Automatic,
    Group,
    Keep,
    Overwrite,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Managed {
    selection: SkillSelection,
    destination: PathBuf,
    links: BTreeMap<String, LinkId>,
    #[serde(default)]
    include_instructions: bool,
    global: Option<OwnedLink>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct OwnedLink {
    target: PathBuf,
    id: LinkId,
}

impl OwnedLink {
    fn switch(&self, path: &Path, target: &Path) -> io::Result<()> {
        // A failed switch must leave the old link working.
        let id = u128::from_le_bytes(crate::machines::noise::random_id()?);
        let temp = path.with_file_name(format!(".lithium-link-{id:032x}"));
        symlink(target, &temp)?;
        let result = if self.id.owns(path, &self.target) {
            fs::rename(&temp, path)
        } else {
            Err(io::Error::other(format!("The link at {} changed. Review it again.", path.display())))
        };
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result
    }
}

impl Managed {
    fn owns(&self, name: &str, target: &Path) -> bool {
        self.links.get(name).is_some_and(|id| id.owns(&self.destination.join(name), target))
    }
}

impl Settings {
    pub(super) fn native_action(
        &mut self,
        action: NativeSkills,
        home: &Path,
        notices: &mut Vec<String>,
    ) -> io::Result<Option<Box<SkillPlan>>> {
        let overwrite = matches!(action, NativeSkills::Overwrite(_));
        match action {
            NativeSkills::Stop(harness) => {
                self.native_skills.remove(&harness);
                Ok(None)
            }
            NativeSkills::Review { harness, selection, instructions } => {
                let folder = self.local_folder(home)?;
                let include = instructions.unwrap_or_else(|| {
                    self.native_skills
                        .get(&harness)
                        .map_or(self.instructions.is_some(), |managed| managed.include_instructions)
                });
                let plan = self.skill_plan(&Profiles::current()?, &folder, home, harness, selection, include)?;
                Ok(Some(Box::new(replacement::review(plan))))
            }
            NativeSkills::Apply(approved) | NativeSkills::Overwrite(approved) => {
                let folder = self.local_folder(home)?;
                let current = self.skill_plan(
                    &Profiles::current()?,
                    &folder,
                    home,
                    approved.harness,
                    approved.selection.clone(),
                    approved.instructions.included,
                )?;
                let current = replacement::review(current);
                if current != approved {
                    return Err(io::Error::other("The library or native files changed. Review the changes again."));
                }
                notices.extend(self.install(&current, if overwrite { Install::Overwrite } else { Install::Keep }));
                Ok(None)
            }
        }
    }

    fn local_folder(&self, home: &Path) -> io::Result<AgentFolder> {
        let path = self.source.as_deref().ok_or_else(|| io::Error::other("Choose a library first."))?;
        source::inspect(path, home)
    }

    pub(super) fn native_status(&self, folder: Option<&AgentFolder>, home: &Path) -> BTreeMap<Harness, SkillPlan> {
        self.native_skills
            .iter()
            .map(|(&harness, managed)| {
                let read = || {
                    let folder =
                        folder.filter(|f| !f.unavailable).ok_or_else(|| io::Error::other("Library unavailable"))?;
                    self.skill_plan(
                        &Profiles::current()?,
                        folder,
                        home,
                        harness,
                        managed.selection.clone(),
                        managed.include_instructions,
                    )
                };
                let plan = read().unwrap_or_else(|error| SkillPlan {
                    harness,
                    selection: managed.selection.clone(),
                    instructions: InstructionPlan {
                        included: managed.include_instructions,
                        source: None,
                        destination: String::new(),
                        change: InstructionChange::Blocked(error.to_string()),
                        other_files: Vec::new(),
                    },
                    library: folder.map(|f| f.path.clone()).unwrap_or_default(),
                    destination: managed.destination.display().to_string(),
                    problem: Some(error.to_string()),
                    changes: BTreeMap::new(),
                });
                (harness, plan)
            })
            .collect()
    }

    fn link_group(
        &mut self,
        profiles: &Profiles,
        folder: &AgentFolder,
        home: &Path,
        providers: &std::collections::BTreeSet<Harness>,
    ) {
        let global = self.instructions.as_ref().is_some_and(|name| folder.documents.contains(name))
            && !self.waiting_for_instructions();
        for &harness in providers {
            if let Ok(plan) = self.skill_plan(profiles, folder, home, harness, SkillSelection::All, global) {
                self.install(&plan, Install::Group);
            }
        }
    }

    fn install(&mut self, plan: &SkillPlan, mode: Install) -> Vec<String> {
        let automatic = mode == Install::Automatic;
        let destination = Path::new(&plan.destination);
        let skills = Path::new(&plan.library).join("skills");
        let managed = self.native_skills.entry(plan.harness).or_insert_with(|| Managed {
            selection: plan.selection.clone(),
            destination: destination.to_owned(),
            links: BTreeMap::new(),
            include_instructions: false,
            global: None,
        });
        managed.selection = plan.selection.clone();
        if !automatic {
            managed.include_instructions = plan.instructions.included;
        }
        let mut notices = Vec::new();
        // Group enrollment permits additions for enabled providers. Replacing or withdrawing
        // a link still requires review on the affected machine.
        if !automatic
            && (mode != Install::Group
                || matches!(
                    plan.instructions.change,
                    InstructionChange::Link | InstructionChange::Linked | InstructionChange::Existing(_)
                ))
            && let Err(error) = managed.install_instructions(&plan.instructions, mode, &mut notices)
        {
            notices.push(format!("Cannot change {}. {error}", plan.instructions.destination));
        }
        for (name, change) in &plan.changes {
            let path = destination.join(name);
            let target = skills.join(name);
            let mut apply = || -> io::Result<()> {
                match change {
                    SkillChange::Link if !automatic || !managed.links.contains_key(name) => {
                        fs::DirBuilder::new().mode(0o700).recursive(true).create(destination)?;
                        if destination.canonicalize()? != destination || target.canonicalize()? != target {
                            return Err(io::Error::other("A skill location changed. Review the changes again."));
                        }
                        symlink(&target, &path)?;
                        managed.links.insert(name.clone(), LinkId::at(&path, &target)?);
                    }
                    SkillChange::Conflict(original) if mode == Install::Overwrite => {
                        replacement::exchange(&path, &target, original, &mut notices)?;
                        managed.links.insert(name.clone(), LinkId::at(&path, &target)?);
                    }
                    SkillChange::Remove if !automatic && mode != Install::Group && managed.owns(name, &target) => {
                        fs::remove_file(&path)?;
                        managed.links.remove(name);
                    }
                    _ => {}
                }
                Ok(())
            };
            // Retain ownership of successful links even if another item could not be changed.
            if let Err(error) = apply() {
                notices.push(format!("Cannot change {}. {error}", path.display()));
            }
        }
        notices
    }
}

#[derive(PartialEq)]
struct Inventory {
    library: PathBuf,
    providers: Option<std::collections::BTreeSet<Harness>>,
    instructions: Option<SystemTime>,
    locations: Vec<Option<SystemTime>>,
    packages: Vec<(String, Option<SystemTime>)>,
}

impl Configuration {
    fn register_additions(&self, last: &mut Option<Inventory>) -> io::Result<bool> {
        let _guard = lock(&self.writing);
        let mut settings = self.read()?;
        let folder = settings.local_folder(self.home.path())?;
        let library = PathBuf::from(&folder.path);
        let skills = library.join("skills");
        let packages = folder
            .skills
            .iter()
            .filter(|name| settings.includes_skill(name))
            .map(|name| {
                let modified = skills.join(name).join("SKILL.md").symlink_metadata().and_then(|m| m.modified()).ok();
                (name.clone(), modified)
            })
            .collect();
        let providers = settings.following.then(|| self.providers());
        let instructions = settings
            .instructions
            .as_ref()
            .and_then(|name| library.join(name).symlink_metadata().and_then(|meta| meta.modified()).ok());
        let profiles = Profiles::current()?;
        let locations = providers
            .iter()
            .flatten()
            .flat_map(|&harness| {
                let (profile, _) = profiles.locations(harness);
                [profile, profiles.skill_directory(harness)].map(|path| path.metadata().and_then(|m| m.modified()).ok())
            })
            .collect();
        let stamp = Inventory { library, packages, providers, instructions, locations };
        if last.as_ref() == Some(&stamp) {
            return Ok(false);
        }
        let before = settings.clone();
        if let Some(providers) = &stamp.providers {
            settings.approved_library()?;
            settings.link_group(&profiles, &folder, self.home.path(), providers);
        } else {
            for plan in settings.native_status(Some(&folder), self.home.path()).values() {
                if plan.problem.is_none() {
                    settings.install(plan, Install::Automatic);
                }
            }
        }
        if settings != before {
            self.save(settings)?;
        }
        *last = Some(stamp);
        Ok(true)
    }
}

impl Machines {
    pub(super) async fn watch_native(self: Arc<Self>, config: Arc<Configuration>) {
        let mut active = config.native_active.subscribe();
        {
            let _guard = lock(&config.writing);
            config.native_active.send_replace(config.read().is_ok_and(|s| s.following || !s.native_skills.is_empty()));
        }
        let mut last = None;
        loop {
            if *active.borrow_and_update() {
                let config = config.clone();
                let Ok((seen, changed)) = tokio::task::spawn_blocking(move || {
                    let changed = config.register_additions(&mut last).unwrap_or(false);
                    (last, changed)
                })
                .await
                else {
                    return;
                };
                last = seen;
                if changed {
                    self.list.send(crate::thread::ListChange::ConfigurationChanged);
                }
            } else {
                last = None;
            }
            tokio::select! {
                result = active.changed() => if result.is_err() {return},
                _ = tokio::time::sleep(Duration::from_secs(3)), if last.is_some() || *active.borrow() => {}
            }
        }
    }
}

#[cfg(test)]
mod tests;
