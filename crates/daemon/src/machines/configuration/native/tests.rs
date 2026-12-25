use super::*;
use lithium_protocol::Home;
use lithium_testing::TestFolder;

struct Library {
    _temp: TestFolder,
    profiles: Profiles,
    private: PathBuf,
    folder: AgentFolder,
}

impl Library {
    fn new() -> Self {
        Self::at("library")
    }

    fn at(name: &str) -> Self {
        let temp = TestFolder::new("native", 0);
        let home = temp.path().canonicalize().unwrap();
        let private = home.join(".lithium");
        fs::create_dir(&private).unwrap();
        let library = home.join(name);
        let package = library.join("skills/review");
        fs::create_dir_all(&package).unwrap();
        fs::write(package.join("SKILL.md"), "---\nname: review\ndescription: Review changes\n---\n").unwrap();
        fs::write(library.join("AGENTS.md"), "Global instructions").unwrap();
        fs::write(library.join("CLAUDE.md"), "Other instructions").unwrap();
        let folder = source::inspect(&library, &private).unwrap();
        let profiles = Profiles { codex: home.join(".codex"), claude: home.join(".claude"), home };
        Self { _temp: temp, profiles, private, folder }
    }

    fn global(&self, settings: &Settings, included: bool) -> SkillPlan {
        settings
            .skill_plan(&self.profiles, &self.folder, &self.private, Harness::Codex, SkillSelection::All, included)
            .unwrap()
    }

    fn review(&self, settings: &Settings, selection: SkillSelection) -> SkillPlan {
        let plan =
            settings.skill_plan(&self.profiles, &self.folder, &self.private, Harness::Codex, selection, false).unwrap();
        replacement::review(plan)
    }
}

#[test]
fn uninstall_export_retargets_only_agent_links_still_owned_by_lithium() {
    let library = Library::at(".lithium");
    let home = Home::at(&library.private);
    let mut settings = Settings {
        source: Some(library.private.clone()),
        instructions: Some("AGENTS.md".into()),
        ..Default::default()
    };
    assert!(settings.install(&library.global(&settings, true), Install::Keep).is_empty());
    fs::create_dir(home.userdata()).unwrap();
    Configuration::new(&home).save(settings).unwrap();
    let skill = library.profiles.codex.join("skills/review");
    let original = fs::read_link(&skill).unwrap();
    let replacement = skill.with_file_name("replacement");
    symlink(&original, &replacement).unwrap();
    fs::rename(replacement, &skill).unwrap();

    let review = UninstallLibrary::review(&home, &library.profiles).unwrap().unwrap();
    review.export(true).unwrap();
    review.remove().unwrap();
    assert_eq!(fs::read_link(skill).unwrap(), original);
    assert_eq!(fs::read_to_string(library.profiles.codex.join("AGENTS.md")).unwrap(), "Global instructions");
}

#[test]
fn uninstall_keeps_library_edits_made_after_export() {
    let library = Library::at(".lithium");
    let file = library.private.join("skills/review/.settings");
    fs::write(&file, "old").unwrap();
    let review = UninstallLibrary::review(&Home::at(&library.private), &library.profiles).unwrap().unwrap();
    review.export(false).unwrap();
    fs::write(&file, "new").unwrap();
    assert!(review.remove().is_err());
    assert_eq!(fs::read_to_string(file).unwrap(), "new");
    assert_eq!(fs::read_to_string(review.destination.join("skills/review/.settings")).unwrap(), "old");
}

#[test]
fn linking_a_skill_cannot_activate_another_harness_through_a_dangling_alias() {
    for (path, target) in [
        (".agents/skills", "../.codex/skills"),
        (".agents/skills", "../.codex/Skills"),
        (".claude/skills/old", "../../.codex/skills/review"),
    ] {
        let library = Library::new();
        let link = library.profiles.home.join(path);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink(target, &link).unwrap();
        let mut settings = Settings::default();
        let plan = library.review(&settings, SkillSelection::All);
        assert!(settings.install(&plan, Install::Keep).is_empty());
        assert!(!link.exists(), "{path} now exposes an unselected skill");
        if target.ends_with("Skills") && !library.profiles.home.join("LIBRARY").exists() {
            assert!(library.profiles.codex.join("skills/review/SKILL.md").is_file());
        } else {
            assert!(matches!(plan.changes["review"], SkillChange::Blocked(_)));
        }
    }
}

#[test]
fn deselection_preserves_a_user_replacement_even_when_it_points_to_the_same_package() {
    let library = Library::new();
    let mut settings = Settings::default();
    let plan = library.review(&settings, SkillSelection::All);
    assert!(settings.install(&plan, Install::Keep).is_empty());
    let path = library.profiles.codex.join("skills/review");
    let target = fs::read_link(&path).unwrap();
    let other = path.with_file_name("replacement");
    symlink(&target, &other).unwrap();
    fs::rename(other, &path).unwrap();
    let plan = library.review(&settings, SkillSelection::Selected(Default::default()));
    assert!(settings.install(&plan, Install::Keep).is_empty());
    assert_eq!(fs::read_link(&path).unwrap(), target);
}

#[test]
fn removing_a_skill_must_not_break_another_harness_that_uses_its_link() {
    let library = Library::new();
    let mut settings = Settings::default();
    let plan = library.review(&settings, SkillSelection::All);
    assert!(settings.install(&plan, Install::Keep).is_empty());
    let codex = library.profiles.codex.join("skills/review");
    let claude = library.profiles.claude.join("skills/review");
    fs::create_dir_all(claude.parent().unwrap()).unwrap();
    let other_case = codex.with_file_name("Review");
    symlink(if other_case.exists() { &other_case } else { &codex }, &claude).unwrap();
    let plan = library.review(&settings, SkillSelection::Selected(Default::default()));
    assert!(settings.install(&plan, Install::Keep).is_empty());
    assert!(claude.join("SKILL.md").is_file());
    assert!(matches!(plan.changes["review"], SkillChange::Blocked(_)));

    fs::remove_file(&claude).unwrap();
    symlink(Path::new(&library.folder.path).join("skills/review"), &claude).unwrap();
    let plan = library.review(&settings, SkillSelection::Selected(Default::default()));
    assert!(settings.install(&plan, Install::Keep).is_empty());
    assert!(!codex.is_symlink());
    assert!(claude.join("SKILL.md").is_file());
}

#[test]
fn a_deselected_skill_stays_out_of_the_harness_when_the_package_returns() {
    let mut library = Library::new();
    let mut settings = Settings::default();
    let plan = library.review(&settings, SkillSelection::All);
    assert!(settings.install(&plan, Install::Keep).is_empty());
    let root = PathBuf::from(&library.folder.path);
    let package = root.join("skills/review");
    let link = library.profiles.codex.join("skills/review");
    assert!(link.join("SKILL.md").is_file());
    fs::rename(&package, root.join("aside")).unwrap();
    library.folder = source::inspect(&root, &library.private).unwrap();
    let plan = library.review(&settings, SkillSelection::Selected(Default::default()));
    assert!(settings.install(&plan, Install::Keep).is_empty());
    fs::rename(root.join("aside"), package).unwrap();
    assert!(!link.join("SKILL.md").exists());
}

fn preview_import(library: &Library, source: &str) -> lithium_protocol::configuration::ImportPlan {
    use lithium_protocol::configuration::{Import, ImportChoice, ImportLibrary};
    let skill = library.profiles.inventory().skills.remove(0);
    let choice = ImportChoice {
        library: Some(ImportLibrary::CreateAt(library.profiles.home.join("new").display().to_string())),
        name: skill.name,
        revision: skill.revision,
        source: source.into(),
        installations: ["~/.codex/skills/review".to_owned()].into(),
    };
    *Settings::default()
        .import(&library.profiles, Import::Review(choice), &library.private, &mut Vec::new())
        .unwrap()
        .unwrap()
}

#[test]
fn an_edit_to_a_supporting_file_invalidates_an_import_before_any_move() {
    use lithium_protocol::configuration::Import;
    let library = Library::new();
    let profile = &library.profiles;
    let native = profile.codex.join("skills/review");
    fs::create_dir_all(&native).unwrap();
    fs::write(native.join("SKILL.md"), "---\nname: review\ndescription: Check a change\n---\n").unwrap();
    fs::write(native.join(".rules"), "old").unwrap();
    let plan = preview_import(&library, "~/.codex/skills/review");
    fs::write(native.join(".rules"), "new").unwrap();
    let applied = Settings::default().import(profile, Import::Apply(plan), &library.private, &mut Vec::new());
    assert!(applied.is_err());
    assert!(!native.is_symlink() && !profile.home.join("new").exists());
}

#[test]
fn importing_one_of_two_links_keeps_the_other_installation_independent() {
    use lithium_protocol::configuration::Import;
    let library = Library::new();
    let profile = &library.profiles;
    let original = profile.home.join("library/skills/review");
    for root in [&profile.codex, &profile.claude] {
        fs::create_dir_all(root.join("skills")).unwrap();
        symlink(&original, root.join("skills/review")).unwrap();
    }
    let plan = preview_import(&library, "~/library/skills/review");
    Settings::default().import(profile, Import::Apply(plan), &library.private, &mut Vec::new()).unwrap();
    fs::write(profile.home.join("new/skills/review/SKILL.md"), "edited").unwrap();
    assert_eq!(fs::read_to_string(profile.codex.join("skills/review/SKILL.md")).unwrap(), "edited");
    assert_eq!(profile.claude.join("skills/review").canonicalize().unwrap(), original);
    assert_eq!(
        fs::read_to_string(original.join("SKILL.md")).unwrap(),
        "---\nname: review\ndescription: Review changes\n---\n"
    );
}

#[test]
fn the_machine_selection_limits_new_links_without_withdrawing_existing_ones() {
    let library = Library::new();
    let mut settings = Settings { source: Some(library.folder.path.clone().into()), ..Settings::default() };
    let link = library.profiles.codex.join("skills/review");
    for (skills, mode, linked) in [
        (SkillSelection::Selected(Default::default()), Install::Keep, false),
        (SkillSelection::All, Install::Automatic, true),
        (SkillSelection::Selected(Default::default()), Install::Automatic, true),
    ] {
        let plan = lithium_protocol::configuration::PeerPlan { skills, receive_only: false };
        settings.peers =
            Some(settings.approve_peers(&library.folder.path, &None, plan, &library.private, None).unwrap());
        let review = library.review(&settings, SkillSelection::All);
        assert!(settings.install(&review, mode).is_empty());
        assert_eq!(link.join("SKILL.md").is_file(), linked);
    }
}

#[test]
fn switching_documents_preserves_a_file_that_replaced_the_link_since_review() {
    let library = Library::new();
    let mut settings = Settings { instructions: Some("AGENTS.md".into()), ..Default::default() };
    let first = library.global(&settings, true);
    assert!(settings.install(&first, Install::Keep).is_empty());
    settings.instructions = Some("CLAUDE.md".into());
    let switch = library.global(&settings, true);
    let native = library.profiles.codex.join("AGENTS.md");
    fs::remove_file(&native).unwrap();
    fs::write(&native, "my local edits").unwrap();

    assert!(!settings.install(&switch, Install::Keep).is_empty());
    assert_eq!(fs::read_to_string(native).unwrap(), "my local edits");
}

#[test]
fn linking_codex_cannot_also_enable_an_unselected_harness() {
    let library = Library::new();
    fs::create_dir(&library.profiles.claude).unwrap();
    let alias = library.profiles.claude.join("CLAUDE.md");
    symlink("../.codex/AGENTS.md", &alias).unwrap();
    let mut settings = Settings { instructions: Some("AGENTS.md".into()), ..Default::default() };
    let plan = library.global(&settings, true);
    assert!(settings.install(&plan, Install::Keep).is_empty());
    assert!(!alias.try_exists().unwrap());
    assert!(library.profiles.codex.join("skills/review/SKILL.md").is_file());
}

#[test]
fn a_codex_override_blocks_sharing_but_allows_independent_withdrawal() {
    let library = Library::new();
    let mut settings = Settings { instructions: Some("AGENTS.md".into()), ..Default::default() };
    let first = library.global(&settings, true);
    assert!(settings.install(&first, Install::Keep).is_empty());
    let other = library.profiles.codex.join("AGENTS.override.md");
    fs::write(&other, "use my own instructions").unwrap();
    let plan = library.global(&settings, true);
    assert!(matches!(plan.instructions.change, InstructionChange::Blocked(_)));
    let withdraw = library.global(&settings, false);
    assert!(settings.install(&withdraw, Install::Keep).is_empty());
    assert!(!library.profiles.codex.join("AGENTS.md").is_symlink());
    assert_eq!(fs::read_to_string(other).unwrap(), "use my own instructions");
}

#[test]
fn an_existing_personal_skill_is_replaced_only_by_explicit_choice_and_stays_recoverable() {
    let library = Library::new();
    let mut settings = Settings::default();
    let skill = library.profiles.codex.join("skills/review");
    fs::create_dir_all(&skill).unwrap();
    fs::write(skill.join("SKILL.md"), "my review").unwrap();
    fs::write(skill.join("notes"), "personal notes").unwrap();

    let plan = library.review(&settings, SkillSelection::All);
    let SkillChange::Conflict(original) = &plan.changes["review"] else { panic!("Expected a conflict") };
    settings.install(&plan, Install::Keep);
    settings.install(&plan, Install::Automatic);
    assert_eq!(fs::read_to_string(skill.join("SKILL.md")).unwrap(), "my review");

    settings.install(&plan, Install::Overwrite);
    assert_eq!(fs::read_link(skill).unwrap(), Path::new(&library.folder.path).join("skills/review"));
    let backup = Path::new(&original.backup);
    assert_eq!(fs::read_to_string(backup.join("notes")).unwrap(), "personal notes");
    assert_eq!(fs::read_to_string(backup.join("SKILL.md")).unwrap(), "my review");
}

#[test]
fn editing_a_nested_script_invalidates_approval_to_replace_its_skill() {
    let library = Library::new();
    let mut settings = Settings::default();
    let skill = library.profiles.codex.join("skills/review");
    let script = skill.join("scripts/check");
    fs::create_dir_all(script.parent().unwrap()).unwrap();
    fs::write(skill.join("SKILL.md"), "my review").unwrap();
    fs::write(&script, "first").unwrap();

    let plan = library.review(&settings, SkillSelection::All);
    assert!(matches!(plan.changes["review"], SkillChange::Conflict(_)));
    fs::write(&script, "later").unwrap();
    settings.install(&plan, Install::Overwrite);
    assert_eq!(fs::read_to_string(script).unwrap(), "later");
}

#[test]
fn a_redirected_skills_folder_cannot_install_personal_skills_in_a_plugin() {
    let library = Library::new();
    let plugin = library.profiles.claude.join("plugins/extension/skills");
    fs::create_dir_all(&plugin).unwrap();
    fs::create_dir(&library.profiles.codex).unwrap();
    symlink(&plugin, library.profiles.codex.join("skills")).unwrap();

    let mut settings = Settings::default();
    let plan = library.review(&settings, SkillSelection::All);
    settings.install(&plan, Install::Keep);
    assert!(!plugin.join("review").is_symlink());
}

#[test]
fn group_links_include_the_global_file_and_preserve_a_conflicting_skill() {
    let library = Library::new();
    let original = library.profiles.codex.join("skills/review");
    fs::create_dir_all(&original).unwrap();
    fs::write(original.join("SKILL.md"), "Local instructions").unwrap();
    let mut settings = Settings {
        source: Some(library.folder.path.clone().into()),
        instructions: Some("AGENTS.md".into()),
        ..Settings::default()
    };
    let folder = settings.local_folder(&library.private).unwrap();
    settings.link_group(&library.profiles, &folder, &library.private, &[Harness::Codex].into());
    assert_eq!(fs::read_to_string(library.profiles.codex.join("AGENTS.md")).unwrap(), "Global instructions");
    assert_eq!(fs::read_to_string(original.join("SKILL.md")).unwrap(), "Local instructions");
    assert!(!library.profiles.claude.join("skills/review").exists());
}
