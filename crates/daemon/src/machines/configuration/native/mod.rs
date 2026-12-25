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
    #[serde(default)]
    include_instructions: bool,
    #[serde(flatten)]
    primary: Links,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    profiles: BTreeMap<PathBuf, Links>,
}

// A provider shares its selection, but the right to change a link belongs to just one installation.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Links {
    destination: PathBuf,
    links: BTreeMap<String, LinkId>,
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
    fn new(selection: SkillSelection, destination: &Path) -> Self {
        Self { selection, include_instructions: false, primary: Links::new(destination), profiles: BTreeMap::new() }
    }
}

impl Links {
    fn new(destination: &Path) -> Self {
        Self { destination: destination.to_owned(), links: BTreeMap::new(), global: None }
    }

    fn owns(&self, name: &str, target: &Path) -> bool {
        self.links.get(name).is_some_and(|id| id.owns(&self.destination.join(name), target))
    }
}

impl Settings {
    pub(super) fn native_action(
        &mut self,
        action: NativeSkills,
        home: &Path,
        accounts: &BTreeMap<PathBuf, Harness>,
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
                let profiles = Profiles::current()?;
                let current = self.skill_plan(
                    &profiles,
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
                // The replacement review only covered the primary installation.
                for (path, &harness) in accounts {
                    if harness == current.harness {
                        notices.extend(self.link_profile(&profiles, &folder, home, harness, path, Install::Keep));
                    }
                }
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
                    destination: managed.primary.destination.display().to_string(),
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

    fn link_profile(
        &mut self,
        defaults: &Profiles,
        folder: &AgentFolder,
        home: &Path,
        harness: Harness,
        path: &Path,
        mode: Install,
    ) -> Vec<String> {
        let Some(managed) = self.native_skills.get(&harness) else { return Vec::new() };
        let links = managed.profiles.get(path);
        let mode = if mode == Install::Automatic && links.is_none() { Install::Group } else { mode };
        let plan = self.profile_plan(defaults, folder, home, harness, path, managed);
        let Ok(plan) = plan else {
            return vec![format!("Cannot register the library in {}.", path.display())];
        };
        let managed = self.native_skills.get_mut(&harness).unwrap();
        let links = managed.profiles.entry(path.to_owned()).or_insert_with(|| Links::new(Path::new(&plan.destination)));
        let mut notices = links.install(&plan, mode);
        if matches!(plan.instructions.change, InstructionChange::Conflict(_) | InstructionChange::Blocked(_))
            || plan.changes.values().any(|change| matches!(change, SkillChange::Conflict(_) | SkillChange::Blocked(_)))
        {
            notices.push(format!(
                "Some library links in {} could not be shared. Existing files were kept.",
                path.display()
            ));
        }
        notices
    }

    fn profile_plan(
        &self,
        defaults: &Profiles,
        folder: &AgentFolder,
        home: &Path,
        harness: Harness,
        path: &Path,
        managed: &Managed,
    ) -> io::Result<SkillPlan> {
        if !path.symlink_metadata()?.is_dir() || path.join("skills").is_symlink() {
            return Err(io::Error::other("The account folder has been redirected."));
        }
        let mut profiles = defaults.clone();
        match harness {
            Harness::Claude => profiles.claude = path.to_owned(),
            Harness::Codex => profiles.codex = path.to_owned(),
            Harness::Antigravity => unreachable!("Antigravity has no account folders"),
        }
        let selection = (managed.selection.clone(), managed.include_instructions, managed.profiles.get(path));
        self.skill_plan_including(&profiles, folder, home, harness, selection, None)
    }

    fn install(&mut self, plan: &SkillPlan, mode: Install) -> Vec<String> {
        let managed = self
            .native_skills
            .entry(plan.harness)
            .or_insert_with(|| Managed::new(plan.selection.clone(), Path::new(&plan.destination)));
        managed.selection = plan.selection.clone();
        if mode != Install::Automatic {
            managed.include_instructions = plan.instructions.included;
        }
        managed.primary.install(plan, mode)
    }
}

impl Links {
    fn install(&mut self, plan: &SkillPlan, mode: Install) -> Vec<String> {
        let automatic = mode == Install::Automatic;
        let destination = Path::new(&plan.destination);
        let skills = Path::new(&plan.library).join("skills");
        let mut notices = Vec::new();
        // Group enrollment permits additions for enabled providers. Replacing or withdrawing
        // a link still requires review on the affected machine.
        if !automatic
            && (mode != Install::Group
                || matches!(
                    plan.instructions.change,
                    InstructionChange::Link | InstructionChange::Linked | InstructionChange::Existing(_)
                ))
            && let Err(error) = self.install_instructions(&plan.instructions, mode, &mut notices)
        {
            notices.push(format!("Cannot change {}. {error}", plan.instructions.destination));
        }
        for (name, change) in &plan.changes {
            let path = destination.join(name);
            let target = skills.join(name);
            let mut apply = || -> io::Result<()> {
                match change {
                    SkillChange::Link if !automatic || !self.links.contains_key(name) => {
                        fs::DirBuilder::new().mode(0o700).recursive(true).create(destination)?;
                        if destination.canonicalize()? != destination || target.canonicalize()? != target {
                            return Err(io::Error::other("A skill location changed. Review the changes again."));
                        }
                        symlink(&target, &path)?;
                        self.links.insert(name.clone(), LinkId::at(&path, &target)?);
                    }
                    SkillChange::Conflict(original) if mode == Install::Overwrite => {
                        replacement::exchange(&path, &target, original, &mut notices)?;
                        self.links.insert(name.clone(), LinkId::at(&path, &target)?);
                    }
                    SkillChange::Remove if !automatic && mode != Install::Group && self.owns(name, &target) => {
                        fs::remove_file(&path)?;
                        self.links.remove(name);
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
pub(super) struct Inventory {
    library: PathBuf,
    providers: Option<std::collections::BTreeSet<Harness>>,
    instructions: Option<SystemTime>,
    locations: Vec<Option<SystemTime>>,
    accounts: BTreeMap<PathBuf, Harness>,
    packages: Vec<(String, Option<SystemTime>)>,
}

impl Configuration {
    pub(super) fn profile_homes(&self) -> BTreeMap<PathBuf, Harness> {
        let Some(accounts) = self.accounts.get() else { return BTreeMap::new() };
        let enabled = self.providers();
        accounts
            .profile_homes()
            .into_iter()
            .filter_map(|(_, provider, path)| {
                let harness = enabled.iter().find(|h| h.id() == provider)?;
                Some((path, *harness))
            })
            .collect()
    }

    pub(super) fn register_additions(&self, last: &mut Option<Inventory>) -> io::Result<bool> {
        let _guard = lock(&self.writing);
        let mut settings = self.read()?;
        if !settings.following && settings.native_skills.is_empty() {
            return Ok(false);
        }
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
        let stamp = Inventory { library, packages, providers, instructions, locations, accounts: self.profile_homes() };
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
        let mode = if settings.following { Install::Group } else { Install::Automatic };
        for (path, &harness) in &stamp.accounts {
            settings.link_profile(&profiles, &folder, self.home.path(), harness, path, mode);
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
