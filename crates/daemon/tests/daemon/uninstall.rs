use lithium_testing::TestFolder;
use std::fs;
use std::os::unix::fs::symlink;
use std::process::Command;

#[test]
fn unattended_uninstall_keeps_the_local_conversations() {
    let folder = TestFolder::new("lithium-uninstall", "/socket".len());
    let home = folder.path().join(".lithium");
    let versions = home.join("versions");
    let binary = versions.join("set/bin/lithiumd");
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    let daemon = env!("CARGO_BIN_EXE_lithiumd");
    if fs::hard_link(daemon, &binary).is_err() {
        fs::copy(daemon, &binary).unwrap();
    }
    symlink("set", versions.join("current")).unwrap();
    let thread = home.join("userdata/threads/1.jsonl");
    fs::create_dir_all(thread.parent().unwrap()).unwrap();
    fs::write(&thread, "saved conversation").unwrap();

    let removed = Command::new(&binary)
        .args(["uninstall", "--yes"])
        .env_clear()
        .env("HOME", folder.path())
        .env("LITHIUM_SOCKET", folder.socket("socket"))
        .output()
        .unwrap();

    assert!(removed.status.success(), "{}", String::from_utf8_lossy(&removed.stderr));
    assert!(!versions.exists());
    assert_eq!(fs::read_to_string(thread).unwrap(), "saved conversation");
}
