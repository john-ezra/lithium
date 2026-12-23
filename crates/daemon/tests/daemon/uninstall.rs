use lithium_testing::TestFolder;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;

/// Run by a copy of the daemon installed in `home`, whose parent is the user's own home.
pub fn uninstall(home: &Path, socket: &Path, options: &[&str]) {
    let versions = home.join("versions");
    let binary = versions.join("set/bin/lithiumd");
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    let daemon = env!("CARGO_BIN_EXE_lithiumd");
    // Copied by another process. A child started here meanwhile by any test would inherit the copy while it is open
    // for writing, and a program open for writing cannot be run.
    assert!(Command::new("cp").arg(daemon).arg(&binary).status().unwrap().success());
    symlink("set", versions.join("current")).unwrap();

    let removed = Command::new(&binary)
        .args(["uninstall", "--yes"])
        .args(options)
        .env_clear()
        .env("HOME", home.parent().unwrap())
        .env("LITHIUM_SOCKET", socket)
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

    uninstall(&folder.path().join(".lithium"), &folder.socket("socket"), &[]);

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

    uninstall(&home, &folder.socket("socket"), &["--purge"]);

    assert!(!home.join("userdata").exists());
    for file in kept {
        assert_eq!(fs::read_to_string(home.join(file)).unwrap(), file);
    }
    assert_eq!(fs::read_link(link).unwrap(), home.join("AGENTS.md"));
    assert!(!folder.path().join("Lithium-Config").exists());
}
