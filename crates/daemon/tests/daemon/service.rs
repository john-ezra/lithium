use lithium_testing::TestFolder;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// mise reaches a tool through a link that an upgrade moves to the new version's folder, so a service run through the
/// link runs the new version once started again.
#[test]
fn a_service_installed_from_a_program_reached_through_a_link_runs_it_through_the_link() {
    let folder = TestFolder::new("lithiumd-service-test", 0);
    let version = folder.path().join("installs").join("1.0.0");
    std::fs::create_dir_all(version.join("bin")).unwrap();
    symlink(env!("CARGO_BIN_EXE_lithiumd"), version.join("bin").join("lithiumd")).unwrap();
    symlink("1.0.0", folder.path().join("installs").join("latest")).unwrap();
    let reached = folder.path().join("installs").join("latest").join("bin").join("lithiumd");
    // Limit PATH to the manager stand-ins. Service installation must work without loginctl.
    let managers = folder.path().join("managers");
    std::fs::create_dir(&managers).unwrap();
    for manager in ["systemctl", "launchctl"] {
        lithium_testing::program(&managers, manager, "#!/bin/sh\nexit 0\n");
    }
    let home = folder.path().join("home");
    std::fs::create_dir(&home).unwrap();

    let installed = Command::new(&reached)
        .args(["service", "install"])
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("PATH", &managers)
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

fn files_in(folder: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .flat_map(|path| if path.is_dir() { files_in(&path) } else { vec![path] })
        .collect()
}
