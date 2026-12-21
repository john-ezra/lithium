use super::*;
use lithium_testing::TestFolder;
use std::collections::BTreeSet;
use std::os::unix::fs::{PermissionsExt, symlink};

fn skill(home: &Path, path: &str) -> PathBuf {
    let folder = home.join(path);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("SKILL.md"), "---\nname: review\ndescription: Check a change\n---\n").unwrap();
    folder
}

fn inventory(home: &Path) -> PersonalSkills {
    inspect(home, &home.join(".codex"), &home.join(".claude"))
}

#[test]
fn two_native_links_share_one_folder_but_an_identical_copy_stays_separate() {
    let temp = TestFolder::new("personal", 0);
    let home = temp.path();
    let source = skill(home, "my-skills/review");
    for path in [".codex/skills", ".claude/skills"] {
        fs::create_dir_all(home.join(path)).unwrap();
        symlink(&source, home.join(path).join("review")).unwrap();
    }
    skill(home, ".gemini/config/skills/review");
    let report = inventory(home);
    let [skill] = report.skills.as_slice() else { panic!("{report:?}") };
    let [version] = skill.versions.as_slice() else { panic!("{skill:?}") };
    assert_eq!(version.folders.len(), 2);
    let shared = version.folders.iter().find(|f| f.directory == "~/my-skills/review").unwrap();
    assert_eq!(
        shared.uses.iter().map(|u| u.provider.as_str()).collect::<BTreeSet<_>>(),
        BTreeSet::from(["claude", "codex"])
    );
}

#[test]
fn matching_instructions_do_not_hide_file_or_execute_permission_changes() {
    let temp = TestFolder::new("personal", 0);
    let home = temp.path();
    for (path, mode, contents) in [(".codex/skills/review", 0o700, "a"), (".claude/skills/review", 0o600, "b")] {
        let folder = skill(home, path);
        fs::create_dir(folder.join("scripts")).unwrap();
        let script = folder.join("scripts/check");
        fs::write(&script, "check").unwrap();
        fs::set_permissions(script, fs::Permissions::from_mode(mode)).unwrap();
        fs::write(folder.join(".rules"), contents).unwrap();
    }
    let report = inventory(home);
    let [skill] = report.skills.as_slice() else { panic!("{report:?}") };
    let files: BTreeSet<_> = skill.differences.iter().map(|s| s.path.as_str()).collect();
    assert_eq!(files, BTreeSet::from(["scripts/check", ".rules"]));
}

#[test]
fn matching_links_that_leave_the_package_cannot_make_two_copies_identical() {
    let temp = TestFolder::new("personal", 0);
    let home = temp.path();
    fs::write(home.join("outside"), "private").unwrap();
    for path in [".codex/skills/review", ".claude/skills/review"] {
        let folder = skill(home, path);
        symlink("../../../outside", folder.join("notes")).unwrap();
    }
    let report = inventory(home);
    let [skill] = report.skills.as_slice() else { panic!("{report:?}") };
    assert_eq!(skill.versions.len(), 2);
    assert!(skill.versions.iter().all(|v| !v.problems.is_empty()));
}

#[test]
fn personal_aliases_do_not_turn_synced_skills_into_import_candidates() {
    let temp = TestFolder::new("personal", 0);
    let home = temp.path();
    let synced = skill(home, "profile/skills/synced/review");
    symlink("profile", home.join(".claude")).unwrap();
    symlink(synced, home.join(".claude/skills/review")).unwrap();
    assert!(inventory(home).skills.is_empty());
}
