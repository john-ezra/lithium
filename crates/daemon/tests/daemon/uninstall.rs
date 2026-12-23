use lithium_testing::TestFolder;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;

fn uninstall(folder: &TestFolder, options: &[&str]) {
    let home = folder.path().join(".lithium");
    let versions = home.join("versions");
    let binary = versions.join("set/bin/lithiumd");
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    let daemon = env!("CARGO_BIN_EXE_lithiumd");
    if fs::hard_link(daemon, &binary).is_err() {
        fs::copy(daemon, &binary).unwrap();
    }
    symlink("set", versions.join("current")).unwrap();

    let removed = Command::new(&binary)
        .args(["uninstall", "--yes"])
        .args(options)
        .env_clear()
        .env("HOME", folder.path())
        .env("LITHIUM_SOCKET", folder.socket("socket"))
        .output()
        .unwrap();

    assert!(removed.status.success(), "{}", String::from_utf8_lossy(&removed.stderr));
    assert!(!versions.exists());
}

fn save(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

#[test]
fn unattended_uninstall_keeps_the_local_conversations() {
    let folder = TestFolder::new("lithium-uninstall", "/socket".len());
    let thread = folder.path().join(".lithium/userdata/threads/1.jsonl");
    save(&thread, "saved conversation");

    uninstall(&folder, &[]);

    assert_eq!(fs::read_to_string(thread).unwrap(), "saved conversation");
}

#[test]
fn unattended_purge_removes_private_data_and_keeps_the_library_and_work_in_place() {
    let folder = TestFolder::new("lithium-purge", "/socket".len());
    let home = folder.path().join(".lithium");
    save(&home.join("userdata/threads/1.jsonl"), "saved conversation");
    let kept = ["AGENTS.md", "skills/review/SKILL.md", "docs/guide", "scratch/idea/draft", "worktrees/repo/one/edit"];
    for file in kept {
        save(&home.join(file), file);
    }
    let link = folder.path().join("AGENTS.md");
    symlink(home.join("AGENTS.md"), &link).unwrap();

    uninstall(&folder, &["--purge"]);

    assert!(!home.join("userdata").exists());
    for file in kept {
        assert_eq!(fs::read_to_string(home.join(file)).unwrap(), file);
    }
    assert_eq!(fs::read_link(link).unwrap(), home.join("AGENTS.md"));
    assert!(!folder.path().join("Lithium-Config").exists());
}
