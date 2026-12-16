mod plan;

use super::{Configuration, Settings, lock, source};
use crate::machines::{Machines, personal_skills::Profiles};
use lithium_protocol::configuration::{AgentFolder, Harness, NativeSkills, SkillChange, SkillPlan, SkillSelection};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Managed {
    selection: SkillSelection,
    destination: PathBuf,
    links: BTreeMap<String, Link>,
}

// Matching a path or a target alone must never authorize deleting a user's replacement link.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Link {
    device: u64,
    inode: u64,
    changed: (i64, i64),
}

impl Link {
    fn at(path: &Path, target: &Path) -> io::Result<Self> {
        let meta = path.symlink_metadata()?;
        if !meta.is_symlink() || fs::read_link(path)? != target {
            return Err(io::Error::other("The skill link has changed."));
        }
        Ok(Self { device: meta.dev(), inode: meta.ino(), changed: (meta.ctime(), meta.ctime_nsec()) })
    }
}

impl Managed {
    fn owns(&self, name: &str, target: &Path) -> bool {
        self.links.get(name).is_some_and(|id| Link::at(&self.destination.join(name), target).as_ref().ok() == Some(id))
    }
}

impl Settings {
    pub(super) fn native_action(
        &mut self,
        action: NativeSkills,
        home: &Path,
        notices: &mut Vec<String>,
    ) -> io::Result<Option<Box<SkillPlan>>> {
        match action {
            NativeSkills::Stop(harness) => {
                self.native_skills.remove(&harness);
                Ok(None)
            }
            NativeSkills::Review { harness, selection } => {
                let folder = self.local_folder(home)?;
                let plan = self.skill_plan(&Profiles::current()?, &folder, home, harness, selection)?;
                Ok(Some(Box::new(plan)))
            }
            NativeSkills::Apply(approved) => {
                let folder = self.local_folder(home)?;
                let current = self.skill_plan(
                    &Profiles::current()?,
                    &folder,
                    home,
                    approved.harness,
                    approved.selection.clone(),
                )?;
                if current != approved {
                    return Err(io::Error::other("The library or native skills changed. Review the changes again."));
                }
                notices.extend(self.install(&current, false));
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
                    self.skill_plan(&Profiles::current()?, folder, home, harness, managed.selection.clone())
                };
                let plan = read().unwrap_or_else(|error| SkillPlan {
                    harness,
                    selection: managed.selection.clone(),
                    library: folder.map(|f| f.path.clone()).unwrap_or_default(),
                    destination: managed.destination.display().to_string(),
                    problem: Some(error.to_string()),
                    changes: BTreeMap::new(),
                });
                (harness, plan)
            })
            .collect()
    }

    fn install(&mut self, plan: &SkillPlan, automatic: bool) -> Vec<String> {
        let destination = Path::new(&plan.destination);
        let skills = Path::new(&plan.library).join("skills");
        let managed = self.native_skills.entry(plan.harness).or_insert_with(|| Managed {
            selection: plan.selection.clone(),
            destination: destination.to_owned(),
            links: BTreeMap::new(),
        });
        managed.selection = plan.selection.clone();
        let mut notices = Vec::new();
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
                        managed.links.insert(name.clone(), Link::at(&path, &target)?);
                    }
                    SkillChange::Remove if !automatic && managed.owns(name, &target) => {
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
        let stamp = Inventory { library, packages };
        if last.as_ref() == Some(&stamp) {
            return Ok(false);
        }
        let before = settings.clone();
        for plan in settings.native_status(Some(&folder), self.home.path()).values() {
            if plan.problem.is_none() {
                settings.install(plan, true);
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
    pub(crate) async fn watch_native_skills(self: Arc<Self>) {
        let config = &self.configuration;
        let mut active = config.native_active.subscribe();
        {
            let _guard = lock(&config.writing);
            config.native_active.send_replace(config.read().is_ok_and(|s| !s.native_skills.is_empty()));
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
