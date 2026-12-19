#![cfg(unix)]

use lithium_testing::TestFolder;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::process::Command;

#[test]
fn returning_to_stable_keeps_dev_until_stable_includes_its_changes() {
    let folder = TestFolder::new("release", 16);
    let home = folder.path();
    let dev = "0.25.0-build.42";
    let versions = home.join("versions");
    let build = versions.join(dev);
    fs::create_dir_all(build.join("bin")).unwrap();
    fs::create_dir(versions.join("0.25.0")).unwrap();
    symlink(dev, versions.join("current")).unwrap();
    let program = build.join("bin/lithium");
    fs::copy(env!("CARGO_BIN_EXE_lithium"), &program).unwrap();
    fs::write(build.join("install.sh"), r#"ln -sfn "$LITHIUM_VERSION" "$LITHIUM_HOME/versions/current""#).unwrap();
    let curl = home.join("curl");
    fs::write(
        &curl,
        r#"#!/bin/sh
case "$*" in
    */releases/latest*) echo '{"tag_name":"v0.25.0","prerelease":false,"draft":false}' ;;
    */compare/*) printf '{"base_commit":{"commit":{"tree":{"sha":"dev"}}},"merge_base_commit":{"commit":{"tree":{"sha":"%s"}}}}' "$COMMON" ;;
    *) exit 1 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o755)).unwrap();

    // A higher version from a hotfix branch lacks the Dev migrations. Promotion brings them across.
    for (common, expected) in [("older", dev), ("dev", "0.25.0")] {
        let status = Command::new(&program)
            .arg("update")
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", home.display()))
            .env("LITHIUM_HOME", home)
            .env("LITHIUM_SOCKET", folder.socket("daemon.sock"))
            .env("COMMON", common)
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(fs::read_link(versions.join("current")).unwrap(), std::path::Path::new(expected));
    }
}
