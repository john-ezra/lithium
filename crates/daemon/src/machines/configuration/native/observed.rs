//! Report the registrations a harness can see independently of the links Lithium has permission to maintain.

use super::{AgentFolder, Harness, InstructionChange, Profiles, Settings, plan};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

use lithium_protocol::configuration::{ObservedHarness, SkillAccess};

impl Settings {
    /// Keys are library folder names, or native names before the user selects a library.
    pub(in crate::machines::configuration) fn observed(
        &self,
        folder: Option<&AgentFolder>,
        home: &Path,
    ) -> BTreeMap<Harness, ObservedHarness> {
        Harness::ALL
            .into_iter()
            .map(|harness| {
                let view = Profiles::current()
                    .and_then(|profiles| self.observe_harness(&profiles, harness, folder, home))
                    .unwrap_or_else(|error| ObservedHarness {
                        skills: BTreeMap::new(),
                        instructions: SkillAccess::Blocked(error.to_string()),
                        problem: Some(error.to_string()),
                    });
                (harness, view)
            })
            .collect()
    }

    fn observe_harness(
        &self,
        profiles: &Profiles,
        harness: Harness,
        folder: Option<&AgentFolder>,
        home: &Path,
    ) -> io::Result<ObservedHarness> {
        if folder.is_some_and(|f| f.unavailable) {
            return Err(io::Error::other("Library unavailable"));
        }
        let index = profiles.discover(harness);
        if harness == Harness::Antigravity
            && let Some(error) = index.manifest_error
        {
            return Err(io::Error::other(error));
        }
        let disabled = if harness == Harness::Codex { plan::disabled_skills(&profiles.codex)? } else { Vec::new() };
        let managed = self.native_skills.get(&harness).map(|m| &m.primary);
        let access = |name: &str, target: &Path, link: &Path| {
            let native = match index.validate(target, name, target, link, &disabled) {
                Ok(native) => native,
                Err(_) if index.exclusion(name, target, link, &disabled).is_some() => return SkillAccess::Disabled,
                Err(error) => return SkillAccess::Blocked(error.to_string()),
            };
            if index.entries.iter().any(|e| e.root != target && e.name.eq_ignore_ascii_case(&native)) {
                return SkillAccess::Conflict;
            }
            if folder.is_none() {
                return SkillAccess::Native;
            }
            if index.entries.iter().any(|e| e.root == target) {
                return if managed.is_some_and(|m| m.owns(name, target)) {
                    SkillAccess::Linked
                } else {
                    SkillAccess::Existing
                };
            }
            match link.symlink_metadata() {
                Ok(_) => SkillAccess::Blocked("Native location is occupied or broken.".into()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => SkillAccess::Missing,
                Err(error) => SkillAccess::Blocked(error.to_string()),
            }
        };
        let skills = if let Some(folder) = folder {
            let root = Path::new(&folder.path).join("skills");
            folder
                .skills
                .iter()
                .map(|name| (name.clone(), access(name, &root.join(name), &index.destination.join(name))))
                .collect()
        } else {
            index
                .entries
                .iter()
                .map(|entry| (entry.name.clone(), access(&entry.name, &entry.root, &entry.path)))
                .collect()
        };
        let instructions = match folder.and_then(|f| f.instructions.as_ref().map(|file| (f, file))) {
            Some((folder, name)) if folder.documents.contains(name) => {
                let selected = Path::new(&folder.path).join(name);
                let global = managed.and_then(|m| m.global.as_ref());
                match profiles.instruction_plan(harness, home, global, Some(selected), true).change {
                    InstructionChange::Linked => SkillAccess::Linked,
                    InstructionChange::Existing(_) => SkillAccess::Existing,
                    InstructionChange::Conflict(_) | InstructionChange::Switch(_) => SkillAccess::Conflict,
                    InstructionChange::Blocked(error) => SkillAccess::Blocked(error),
                    InstructionChange::Link | InstructionChange::Remove | InstructionChange::Unchanged => {
                        SkillAccess::Missing
                    }
                }
            }
            Some(_) => SkillAccess::Blocked("Selected global file is missing.".into()),
            None => native_instructions(profiles, harness),
        };
        Ok(ObservedHarness { skills, instructions, problem: None })
    }
}

fn native_instructions(profiles: &Profiles, harness: Harness) -> SkillAccess {
    let (profile, names) = profiles.locations(harness);
    let mut result = SkillAccess::Missing;
    for name in names {
        let file = profile.join(name);
        match fs::symlink_metadata(&file) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return SkillAccess::Blocked(e.to_string()),
            Ok(_) if !file.is_file() => return SkillAccess::Blocked("Cannot read native instructions.".into()),
            Ok(_) if result == SkillAccess::Native => return SkillAccess::Conflict,
            Ok(_) => result = SkillAccess::Native,
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machines::configuration::source;
    use lithium_testing::TestFolder;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_manual_link_follows_library_edits_but_a_same_name_copy_does_not() {
        let temp = TestFolder::new("observed", 0);
        let home = temp.path().canonicalize().unwrap();
        let private = home.join(".lithium");
        let library = home.join("library");
        let package = library.join("skills/review");
        let profiles = Profiles { codex: home.join(".codex"), claude: home.join(".claude"), home };
        let copy = profiles.codex.join("skills/review");
        for dir in [&private, &package, &copy, &profiles.claude.join("skills")] {
            fs::create_dir_all(dir).unwrap();
        }
        let manifest = package.join("SKILL.md");
        fs::write(&manifest, "---\nname: review\ndescription: Review changes\n---\n").unwrap();
        fs::copy(&manifest, copy.join("SKILL.md")).unwrap();
        symlink(&package, profiles.claude.join("skills/review")).unwrap();
        let folder = source::inspect(&library, &private).unwrap();
        let settings = Settings::default();
        let see = |harness| settings.observe_harness(&profiles, harness, Some(&folder), &private).unwrap();
        assert_eq!(see(Harness::Claude).skills["review"], SkillAccess::Existing);
        assert_eq!(see(Harness::Codex).skills["review"], SkillAccess::Conflict);
        assert_eq!(see(Harness::Antigravity).skills["review"], SkillAccess::Missing);
    }
}
