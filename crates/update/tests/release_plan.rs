//! What `bin/next-version` plans for the Mac's desktop app. A release, once published, cannot be taken back, so the
//! app is published only when the one switch in that script says so, and a check plans it either way.

#![cfg(unix)]

use lithium_testing::TestFolder;
use std::path::Path;
use std::process::Command;

fn run(folder: &Path, program: &str, args: &[&str]) -> String {
    let ran = Command::new(program).current_dir(folder).args(args).output().unwrap();
    assert!(ran.status.success(), "{program} {args:?}: {}", String::from_utf8_lossy(&ran.stderr));
    String::from_utf8(ran.stdout).unwrap()
}

/// The platforms the plan made by `bin/next-version` with `args` builds the desktop app for.
fn desktop_platforms(folder: &Path, script: &Path, args: &[&str]) -> Vec<String> {
    let plan: serde_json::Value =
        serde_json::from_str(&run(folder, "node", &[&[script.to_str().unwrap()], args].concat())).unwrap();
    let desktop = plan["packages"].as_array().unwrap().iter().find(|package| package["name"] == "lithium-gui").unwrap();
    desktop["platforms"].as_array().unwrap().iter().map(|platform| platform.as_str().unwrap().to_owned()).collect()
}

#[test]
fn a_release_holds_the_mac_desktop_app_only_when_the_switch_says_so() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bin/next-version");
    let switched_on = std::fs::read_to_string(&script).unwrap().contains("const publishMacDesktop = true;");

    // A repository as small as the script can plan from: the three packages, a first release, and one change since.
    let folder = TestFolder::new("release-plan", 0);
    let root = folder.path();
    let package = |at: &str, name: &str, manifest: &str| {
        std::fs::create_dir_all(root.join(at).join("src")).unwrap();
        std::fs::write(root.join(at).join("src/main.rs"), "fn main() {}\n").unwrap();
        let manifest = format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2021\"\n{manifest}");
        std::fs::write(root.join(at).join("Cargo.toml"), manifest).unwrap();
    };
    package("crates/daemon", "lithiumd", "");
    package("crates/tui", "lithium", "");
    package("apps/gui", "lithium-gui", "[workspace]\n");
    let lines = "lithiumd = \"0.2\"\nlithium = \"0.2\"\nlithium-gui = \"0.2\"\n";
    let workspace = format!(
        "[workspace]\nresolver = \"2\"\nmembers = [\"crates/*\"]\nexclude = [\"apps/gui\"]\n\n\
         [workspace.metadata.release-lines]\n{lines}"
    );
    std::fs::write(root.join("Cargo.toml"), workspace).unwrap();
    run(root, "cargo", &["generate-lockfile", "--offline"]);
    run(&root.join("apps/gui"), "cargo", &["generate-lockfile", "--offline"]);
    let git = |args: &[&str]| {
        let quiet = ["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false"];
        run(root, "git", &[&quiet, args].concat())
    };
    git(&["init", "--quiet"]);
    git(&["add", "Cargo.toml", "Cargo.lock", "apps", "crates"]);
    git(&["commit", "--quiet", "--message", "First"]);
    git(&["tag", "v0.1.0"]);
    std::fs::write(root.join("crates/daemon/src/main.rs"), "fn main() {}\n// Changed.\n").unwrap();
    git(&["add", "crates/daemon/src/main.rs"]);
    git(&["commit", "--quiet", "--message", "Second"]);
    // A Stable release is planned from main, which holds everything that dev does.
    git(&["update-ref", "refs/remotes/origin/dev", "HEAD"]);

    let linux = ["linux-x64", "linux-arm64"].map(str::to_owned).to_vec();
    let with_mac = [linux.clone(), vec!["macos-arm64".to_owned()]].concat();
    assert_eq!(desktop_platforms(root, &script, &["check", "HEAD"]), with_mac, "a check must prove the Mac's files");
    for channel in ["dev", "stable"] {
        let planned = desktop_platforms(root, &script, &[channel, "HEAD", "v0.1.0"]);
        assert_eq!(planned, if switched_on { with_mac.clone() } else { linux.clone() }, "the {channel} release");
    }
}
