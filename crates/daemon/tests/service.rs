//! The service of the user's login session, as `lithiumd service install` writes it.

use lithium_testing::TestFolder;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A service installed from a program reached through a link, as mise reaches a tool through its link for the version
/// asked for, which an upgrade moves to the new version's folder, runs the program through that link, so that started
/// again after an upgrade it runs the new version, and never goes on running the old one.
#[test]
fn a_service_installed_from_a_program_reached_through_a_link_runs_it_through_the_link() {
    let folder = TestFolder::new("lithiumd-service-test", 0);
    let version = folder.path().join("installs").join("1.0.0");
    std::fs::create_dir_all(version.join("bin")).unwrap();
    symlink(env!("CARGO_BIN_EXE_lithiumd"), version.join("bin").join("lithiumd")).unwrap();
    symlink("1.0.0", folder.path().join("installs").join("latest")).unwrap();
    let reached = folder.path().join("installs").join("latest").join("bin").join("lithiumd");
    // Stand-ins for the service managers, and for logind, which says the user lingers, so that the user's own are
    // left alone.
    let managers = folder.path().join("managers");
    std::fs::create_dir(&managers).unwrap();
    for (manager, script) in [("systemctl", "exit 0"), ("launchctl", "exit 0"), ("loginctl", "echo yes")] {
        std::fs::write(managers.join(manager), format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(managers.join(manager), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let home = folder.path().join("home");
    std::fs::create_dir(&home).unwrap();

    let installed = Command::new(&reached)
        .args(["service", "install"])
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("PATH", format!("{}:/usr/bin:/bin", managers.display()))
        .env("LITHIUM_SERVICE", "lithiumd-test")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();

    assert!(installed.success(), "the install ended with {installed}");
    let written: Vec<String> = files_in(&home).iter().map(|file| std::fs::read_to_string(file).unwrap()).collect();
    assert!(
        written.iter().any(|text| text.contains(reached.to_str().unwrap())),
        "no service names {reached:?}: {written:?}"
    );
    let named_version = |text: &String| text.contains(version.to_str().unwrap());
    assert!(!written.iter().any(named_version), "the service names the version's own folder: {written:?}");
}

/// Every file in `folder` and in the folders in it.
fn files_in(folder: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .flat_map(|path| if path.is_dir() { files_in(&path) } else { vec![path] })
        .collect()
}
