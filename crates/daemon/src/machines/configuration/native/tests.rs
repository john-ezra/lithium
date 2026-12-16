use super::*;
use lithium_testing::TestFolder;

struct Library {
    _temp: TestFolder,
    profiles: Profiles,
    private: PathBuf,
    folder: AgentFolder,
}

impl Library {
    fn new() -> Self {
        let temp = TestFolder::new("native", 0);
        let home = temp.path().canonicalize().unwrap();
        let private = home.join(".lithium");
        fs::create_dir(&private).unwrap();
        let library = home.join("library");
        let package = library.join("skills/review");
        fs::create_dir_all(&package).unwrap();
        fs::write(package.join("SKILL.md"), "---\nname: review\ndescription: Review changes\n---\n").unwrap();
        let folder = source::inspect(&library, &private).unwrap();
        let profiles = Profiles { codex: home.join(".codex"), claude: home.join(".claude"), home };
        Self { _temp: temp, profiles, private, folder }
    }

    fn review(&self, settings: &Settings, selection: SkillSelection) -> SkillPlan {
        settings.skill_plan(&self.profiles, &self.folder, &self.private, Harness::Codex, selection).unwrap()
    }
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
        assert!(settings.install(&plan, false).is_empty());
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
    assert!(settings.install(&plan, false).is_empty());
    let path = library.profiles.codex.join("skills/review");
    let target = fs::read_link(&path).unwrap();
    let other = path.with_file_name("replacement");
    symlink(&target, &other).unwrap();
    fs::rename(other, &path).unwrap();
    let plan = library.review(&settings, SkillSelection::Selected(Default::default()));
    assert!(settings.install(&plan, false).is_empty());
    assert_eq!(fs::read_link(&path).unwrap(), target);
}

#[test]
fn removing_a_skill_must_not_break_another_harness_that_uses_its_link() {
    let library = Library::new();
    let mut settings = Settings::default();
    let plan = library.review(&settings, SkillSelection::All);
    assert!(settings.install(&plan, false).is_empty());
    let codex = library.profiles.codex.join("skills/review");
    let claude = library.profiles.claude.join("skills/review");
    fs::create_dir_all(claude.parent().unwrap()).unwrap();
    let other_case = codex.with_file_name("Review");
    symlink(if other_case.exists() { &other_case } else { &codex }, &claude).unwrap();
    let plan = library.review(&settings, SkillSelection::Selected(Default::default()));
    assert!(settings.install(&plan, false).is_empty());
    assert!(claude.join("SKILL.md").is_file());
    assert!(matches!(plan.changes["review"], SkillChange::Blocked(_)));

    fs::remove_file(&claude).unwrap();
    symlink(Path::new(&library.folder.path).join("skills/review"), &claude).unwrap();
    let plan = library.review(&settings, SkillSelection::Selected(Default::default()));
    assert!(settings.install(&plan, false).is_empty());
    assert!(!codex.is_symlink());
    assert!(claude.join("SKILL.md").is_file());
}

#[test]
fn a_deselected_skill_stays_out_of_the_harness_when_the_package_returns() {
    let mut library = Library::new();
    let mut settings = Settings::default();
    let plan = library.review(&settings, SkillSelection::All);
    assert!(settings.install(&plan, false).is_empty());
    let root = PathBuf::from(&library.folder.path);
    let package = root.join("skills/review");
    let link = library.profiles.codex.join("skills/review");
    assert!(link.join("SKILL.md").is_file());
    fs::rename(&package, root.join("aside")).unwrap();
    library.folder = source::inspect(&root, &library.private).unwrap();
    let plan = library.review(&settings, SkillSelection::Selected(Default::default()));
    assert!(settings.install(&plan, false).is_empty());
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
