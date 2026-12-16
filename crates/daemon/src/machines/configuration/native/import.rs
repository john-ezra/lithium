// Each published state is usable on its own. A restart needs only another review:
// a complete library entry can be reused and registrations already pointing to it stay in place.
use super::{
    AgentFolder, Harness, Link, Managed, Profiles, Settings, SkillChange, SkillPlan, SkillSelection, plan, source,
};
use crate::machines::personal_skills::{Package, header};
use lithium_protocol::configuration::{Import, ImportChange, ImportChoice, ImportLibrary, ImportPlan, SkillLocation};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, symlink};
use std::path::{Path, PathBuf};

fn changed() -> io::Error {
    io::Error::other("The skill, library or a native location changed. Refresh personal skills and review again.")
}

fn stamp(path: &Path) -> io::Result<(u64, u64, i64, i64)> {
    let meta = path.symlink_metadata()?;
    Ok((meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()))
}

struct Review {
    plan: ImportPlan,
    source: PathBuf,
    library: PathBuf,
    name: String,
    package: Package,
    replacements: BTreeMap<PathBuf, Replacement>,
    automatic: Vec<SkillPlan>,
}

struct Replacement {
    backup: PathBuf,
    stamp: (u64, u64, i64, i64),
    version: String,
    owner: Option<Harness>,
}

impl Settings {
    pub(in crate::machines::configuration) fn import(
        &mut self,
        profiles: &Profiles,
        action: Import,
        home: &Path,
        notices: &mut Vec<String>,
    ) -> io::Result<Option<Box<ImportPlan>>> {
        match action {
            Import::Review(choice) => Ok(Some(Box::new(self.review_import(profiles, home, choice)?.plan))),
            Import::Apply(approved) => {
                let current = self.review_import(profiles, home, approved.choice.clone())?;
                if current.plan != approved {
                    return Err(changed());
                }
                // Keep the ownership of completed links even when a later registration fails.
                match current.install(self, profiles) {
                    Ok(()) => {
                        notices.push(format!("Verified {} and its selected installations.", approved.destination))
                    }
                    Err(e) => notices.push(format!("Import incomplete. {e} Refresh personal skills and review again.")),
                }
                for replacement in current.replacements.values() {
                    if replacement.backup.symlink_metadata().is_ok() {
                        notices.push(format!("Original saved at {}", replacement.backup.display()));
                    }
                }
                Ok(None)
            }
        }
    }

    fn import_library(&self, home: &Path, requested: &Option<ImportLibrary>) -> io::Result<AgentFolder> {
        let library = match (&self.source, requested) {
            (Some(_), None) => self.local_folder(home)?,
            (None, Some(ImportLibrary::Use(input))) => source::inspect(&source::resolve(input, home)?, home)?,
            (None, Some(ImportLibrary::CreateAt(input))) => {
                let path = source::resolve(input, home)?;
                source::check_empty(&path)?;
                source::empty(&path)?
            }
            _ => return Err(changed()),
        };
        let skills = Path::new(&library.path).join("skills");
        if source::projected(&skills)? != skills || (skills.try_exists()? && !skills.is_dir()) {
            return Err(io::Error::other("Choose a library with a regular skills directory."));
        }
        Ok(library)
    }

    fn review_import(&self, profiles: &Profiles, home: &Path, choice: ImportChoice) -> io::Result<Review> {
        let mut library = self.import_library(home, &choice.library)?;
        let skills = Path::new(&library.path).join("skills");
        let inventory = profiles.inventory();
        let skill = inventory
            .skills
            .iter()
            .find(|s| s.name == choice.name && s.revision == choice.revision)
            .ok_or_else(changed)?;
        let folders: Vec<_> = skill.versions.iter().flat_map(|version| &version.folders).collect();
        if !folders.iter().any(|folder| folder.directory == choice.source)
            || !choice.installations.iter().all(|path| folders.iter().flat_map(|f| &f.uses).any(|u| u.path == *path))
        {
            return Err(changed());
        }
        let root = profiles.path(&choice.source)?;
        if root.canonicalize()? != root || (root.starts_with(home.canonicalize()?) && !root.starts_with(&skills)) {
            return Err(changed());
        }
        let source_package = Package::read(&root)?;
        header(&root).map_err(|_| io::Error::other("Import needs a regular SKILL.md."))?;
        let name = library_name(&choice.name, &library.skills, &skills)?;
        let target = skills.join(&name);
        if target.starts_with(&root) && target != root {
            return Err(io::Error::other("The library cannot be inside the skill."));
        }
        // In addition to version equality, require the same directories and links even on a retry after restart.
        let mut digest = Sha256::new();
        digest.update(lithium_protocol::encode(self));
        digest.update(lithium_protocol::encode(&stamp(&root)?));
        if Path::new(&library.path).exists() {
            digest.update(lithium_protocol::encode(&stamp(Path::new(&library.path))?));
        }
        if skills.exists() {
            digest.update(lithium_protocol::encode(&stamp(&skills)?));
        }
        let (package, reuse) = destination(&mut library, &target, &name, source_package.portable(&root), &root)?;
        if reuse {
            digest.update(lithium_protocol::encode(&stamp(&target)?));
        }
        let mut registrations = Vec::new();
        let mut replacements = BTreeMap::new();
        let mut automatic = Vec::new();
        let mut selected = BTreeSet::new();
        let locations: Vec<_> =
            inventory.locations.iter().map(|s| profiles.path(&s.path)).collect::<io::Result<_>>()?;
        for folder in &folders {
            for usage in &folder.uses {
                if !choice.installations.contains(&usage.path) {
                    registrations.push((usage.clone(), ImportChange::Leave));
                    continue;
                }
                let path = profiles.path(&usage.path)?;
                let entry = physical_entry(&path)?;
                let from = profiles.path(&folder.directory)?;
                if path.canonicalize()? != from || (entry.starts_with(home.canonicalize()?) && entry != target) {
                    return Err(changed());
                }
                let harness = Harness::ALL.into_iter().find(|h| h.id() == usage.provider).ok_or_else(changed)?;
                selected.insert(harness);
                let index = profiles.discover(harness);
                let disabled =
                    if harness == Harness::Codex { plan::disabled_skills(&profiles.codex)? } else { Vec::new() };
                let native = index.validate(&root, &name, &target, &path, &disabled)?;
                for other in &index.entries {
                    if other.name.eq_ignore_ascii_case(&native) && physical_entry(&other.path)? != entry {
                        return Err(io::Error::other(format!(
                            "Another {} skill uses this name at {}",
                            usage.provider,
                            other.path.display()
                        )));
                    }
                }
                let identity = stamp(&entry)?;
                digest.update(lithium_protocol::encode(&(&entry, identity, stamp(&from)?)));
                if from == target {
                    registrations.push((usage.clone(), ImportChange::Reuse));
                    continue;
                }
                if entry.starts_with(&skills) || skills.starts_with(&entry) {
                    return Err(io::Error::other("A native location overlaps the library."));
                }
                let destination = source::projected(&index.destination)?;
                let paths = source::NativePaths::at(&destination)?;
                let direct = entry == destination.join(&name);
                let managed = if direct {
                    let restrictions = index.shared_paths(&paths, &paths.key(&destination))?;
                    !restrictions.contains_key(&paths.key(&destination))
                        && !restrictions.contains_key(&paths.key(&entry))
                } else {
                    false
                };
                if managed && self.native_skills.get(&harness).is_some_and(|m| m.destination != destination) {
                    return Err(io::Error::other("The harness location changed. Check Native skills first."));
                }
                let backup = backup_path(&path, &locations)?;
                registrations
                    .push((usage.clone(), ImportChange::Replace { backup: backup.display().to_string(), managed }));
                replacements.entry(entry).or_insert(Replacement {
                    backup,
                    stamp: identity,
                    version: Package::read(&from)?.revision(),
                    owner: managed.then_some(harness),
                });
            }
        }
        check_aliases(profiles, &mut registrations, &mut replacements)?;
        for harness in Harness::ALL {
            if !reuse {
                let paths = source::NativePaths::at(&skills)?;
                if let Some(reason) =
                    profiles.discover(harness).shared_paths(&paths, &paths.key(&target))?.values().next()
                {
                    return Err(io::Error::other(format!(
                        "The library entry could activate another registration. {reason}"
                    )));
                }
            }
            if selected.contains(&harness) {
                continue;
            }
            let Some(managed) = self.native_skills.get(&harness) else { continue };
            if !managed.selection.includes(&name) || managed.links.contains_key(&name) {
                continue;
            }
            let mut plan = self.skill_plan_including(
                profiles,
                &library,
                home,
                harness,
                managed.selection.clone(),
                Some((&name, &root)),
            )?;
            if plan.changes.get(&name) == Some(&SkillChange::Link) {
                let path = Path::new(&plan.destination).join(&name).display().to_string();
                registrations.push((SkillLocation { provider: harness.id().into(), path }, ImportChange::Automatic));
                plan.changes.retain(|key, _| key == &name);
                automatic.push(plan);
            }
        }
        let plan = ImportPlan {
            choice,
            destination: target.display().to_string(),
            reuse,
            files: package.files(),
            registrations,
            revision: lithium_protocol::ContentHash(digest.finalize().into()).to_string(),
        };
        Ok(Review { plan, source: root, library: library.path.into(), name, package, replacements, automatic })
    }
}

fn library_name(name: &str, entries: &[String], skills: &Path) -> io::Result<String> {
    if name.starts_with('.') || name.contains('/') || name.contains(char::is_control) || name.is_empty() {
        return Err(io::Error::other("Use a printable skill name that can be a folder name."));
    }
    let mut matching = None;
    for entry in entries {
        if entry != name && !header(&skills.join(entry))?.0.as_deref().unwrap_or(entry).eq_ignore_ascii_case(name) {
            continue;
        }
        if matching.replace(entry).is_some() {
            return Err(io::Error::other(format!("More than one library entry uses the name {name}.")));
        }
    }
    Ok(matching.cloned().unwrap_or_else(|| name.to_owned()))
}

fn destination(
    library: &mut AgentFolder,
    target: &Path,
    name: &str,
    package: Package,
    root: &Path,
) -> io::Result<(Package, bool)> {
    match target.symlink_metadata() {
        Ok(meta) if meta.is_dir() && library.skills.iter().any(|n| n == name) => {
            let current = Package::read(target)?;
            if !package.identical(&current) && root != target {
                let differences = Package::differences(&[package, current]);
                let first = &differences[0];
                return Err(io::Error::other(format!(
                    "{} already exists. {} differs ({}). Resolve the library copy first.",
                    target.display(),
                    first.path,
                    first.reason
                )));
            }
            Ok((current, true))
        }
        Ok(_) => Err(io::Error::other(format!("Already occupied · {}", target.display()))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            library.skills.push(name.to_owned());
            library.skills.sort();
            Ok((package, false))
        }
        Err(e) => Err(e),
    }
}

// A link that goes through another installation follows that installation. Keep it as the user made it.
fn check_aliases(
    profiles: &Profiles,
    registrations: &mut [(SkillLocation, ImportChange)],
    replacements: &mut BTreeMap<PathBuf, Replacement>,
) -> io::Result<()> {
    let mut kept = BTreeSet::new();
    for (usage, change) in registrations {
        let path = profiles.path(&usage.path)?;
        for entry in replacements.keys() {
            let paths = source::NativePaths::at(entry)?;
            let key = paths.key(entry);
            if !paths.future_key(&path, &key)?.starts_with(&key) {
                continue;
            }
            if *change == ImportChange::Leave {
                return Err(io::Error::other(format!(
                    "{} also uses {}. Include both or leave both alone.",
                    usage.path,
                    entry.display()
                )));
            }
            let alias = physical_entry(&path)?;
            if paths.key(&alias) != key {
                *change = ImportChange::Reuse;
                kept.insert(alias);
            }
        }
    }
    replacements.retain(|path, _| !kept.contains(path));
    Ok(())
}

fn physical_entry(path: &Path) -> io::Result<PathBuf> {
    Ok(path.parent().ok_or_else(changed)?.canonicalize()?.join(path.file_name().ok_or_else(changed)?))
}

// Keep originals outside discovery, on the native filesystem so exchanging a directory and its link is atomic.
fn backup_path(path: &Path, locations: &[PathBuf]) -> io::Result<PathBuf> {
    let root = locations
        .iter()
        .map(|p| if p.ends_with("SKILL.md") { p.parent().unwrap() } else { p })
        .filter(|dir| path.starts_with(dir))
        .min_by_key(|dir| dir.components().count())
        .ok_or_else(changed)?;
    let root = if root == path { physical_entry(path)? } else { root.canonicalize()? };
    let parent = root.parent().ok_or_else(changed)?.join(".lithium-skill-originals");
    if source::projected(&parent)? != parent {
        return Err(io::Error::other("The originals folder is a link. Check it before importing."));
    }
    let name = path.file_name().ok_or_else(changed)?.to_string_lossy();
    for n in 1..=u32::MAX {
        let backup = parent.join(format!("{name}-{n}"));
        match backup.symlink_metadata() {
            Ok(_) => continue,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(backup),
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("Cannot find a free backup path."))
}

impl Review {
    fn install(&self, settings: &mut Settings, profiles: &Profiles) -> io::Result<()> {
        let target = Path::new(&self.plan.destination);
        if !self.plan.reuse {
            let skills = target.parent().unwrap();
            fs::DirBuilder::new().mode(0o700).recursive(true).create(skills)?;
            if skills.canonicalize()? != skills {
                return Err(changed());
            }
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
            let stage = skills.join(format!(".lithium-import-{}", now.as_nanos()));
            fs::DirBuilder::new().mode(0o700).create(&stage)?;
            let publish = || -> io::Result<()> {
                self.package.copy_to(&self.source, &stage)?;
                renameat_with(CWD, &stage, CWD, target, RenameFlags::NOREPLACE)?;
                Ok(())
            };
            if let Err(e) = publish() {
                let _ = fs::remove_dir_all(&stage);
                return Err(e);
            }
        }
        settings.source = Some(self.library.clone());
        let name = &self.name;
        for (path, replacement) in &self.replacements {
            if !self.package.identical(&Package::read(target)?) {
                return Err(changed());
            }
            replacement.exchange(path, target)?;
            if let Some(harness) = replacement.owner {
                let managed = settings.native_skills.entry(harness).or_insert_with(|| Managed {
                    destination: path.parent().unwrap().to_owned(),
                    selection: SkillSelection::Selected(BTreeSet::new()),
                    links: BTreeMap::new(),
                });
                if let SkillSelection::Selected(names) = &mut managed.selection {
                    names.insert(name.clone());
                }
                managed.links.insert(name.clone(), Link::at(path, target)?);
            }
        }
        for plan in &self.automatic {
            if let Some(reason) = settings.install(plan, true).first() {
                return Err(io::Error::other(reason.clone()));
            }
        }
        if !self.package.identical(&Package::read(target)?) {
            return Err(changed());
        }
        for (usage, change) in &self.plan.registrations {
            if change == &ImportChange::Leave {
                continue;
            }
            let path = profiles.path(&usage.path)?;
            let harness = Harness::ALL.into_iter().find(|h| h.id() == usage.provider).ok_or_else(changed)?;
            let index = profiles.discover(harness);
            if !index.entries.iter().any(|e| e.root == target && e.path == path)
                || !self.package.identical(&Package::read(&path.canonicalize()?)?)
            {
                return Err(io::Error::other(format!("Check {} discovery at {}", usage.provider, usage.path)));
            }
        }
        Ok(())
    }
}

impl Replacement {
    fn exchange(&self, path: &Path, target: &Path) -> io::Result<()> {
        let backup = &self.backup;
        let originals = backup.parent().unwrap();
        fs::DirBuilder::new().mode(0o700).recursive(true).create(originals)?;
        if originals.canonicalize()? != originals
            || physical_entry(path)? != path
            || Package::read(&path.canonicalize()?)?.revision() != self.version
            || stamp(path)? != self.stamp
        {
            return Err(changed());
        }
        symlink(target, backup)?;
        if let Err(error) = renameat_with(CWD, backup, CWD, path, RenameFlags::EXCHANGE) {
            let _ = fs::remove_file(backup);
            return Err(error.into());
        }
        Ok(())
    }
}
