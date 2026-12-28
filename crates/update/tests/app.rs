//! The Mac app as the owner of an installation, with the real install script in a stand-in for the app. The app asks
//! the script to set it up each time it opens, with nobody asked, so what it must leave alone is tested here.

#![cfg(unix)]

use lithium_testing::{TestFolder, program};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Stands in for a daemon: it says what it is as a package does, and notes whatever else it is asked beside itself.
const DAEMON: &str = r#"#!/bin/sh
case $1 in
    --package-info) echo "lithiumd 0.30.1 1 1" ;;
    --update-channel) echo stable ;;
    *) echo "$*" >> "$(dirname "$0")/asked" ;;
esac
"#;

fn daemon_in(bin: &Path) {
    std::fs::create_dir_all(bin).unwrap();
    program(bin, "lithiumd", DAEMON);
}

/// A home with the app in it, as `bin/mac-app` lays the app out, and what an open of the app made of it.
struct Mac {
    folder: TestFolder,
}

impl Mac {
    fn new(name: &str) -> Self {
        let folder = TestFolder::new(name, 0);
        let set = folder.path().join("Applications/Lithium.app/Contents/Resources");
        daemon_in(&set.join("bin"));
        std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../install.sh"), set.join("install.sh")).unwrap();
        std::fs::write(set.join("components"), "stable stable-local\n").unwrap();
        std::fs::write(set.join("bin/lithium"), "").unwrap();
        Self { folder }
    }

    fn at(&self, path: &str) -> PathBuf {
        self.folder.path().join(path)
    }

    /// The app opens, and says what it asked of its own daemon and where its command then leads.
    fn open(&self) -> (Option<String>, Option<PathBuf>) {
        let set = self.at("Applications/Lithium.app/Contents/Resources");
        let opened = Command::new("sh")
            .current_dir(&set)
            .args(["./install.sh", "app"])
            .env("HOME", self.folder.path())
            .env("LITHIUM_HOME", self.at("home"))
            .env("LITHIUM_INSTALL_BIN_DIR", self.at("bin"))
            .env("LITHIUM_SERVICE", "lithiumd-test")
            .env("MISE_DATA_DIR", self.at("mise"))
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .unwrap();
        assert!(opened.status.success(), "{}", String::from_utf8_lossy(&opened.stderr));
        (std::fs::read_to_string(set.join("bin/asked")).ok(), std::fs::read_link(self.at("bin/lithium")).ok())
    }
}

#[test]
fn the_app_sets_itself_up_only_where_no_other_owner_holds_lithium() {
    let alone = Mac::new("app-alone");
    let (asked, command) = alone.open();
    assert_eq!(asked.as_deref(), Some("service install\n"));
    assert!(command.is_some_and(|leads| leads.ends_with("Lithium.app/Contents/Resources/bin/lithium")));

    let scripted = Mac::new("app-beside-script");
    daemon_in(&scripted.at("home/versions/set-1/bin"));
    std::fs::write(scripted.at("home/versions/set-1/components"), "stable stable-2026-12-22.9\n").unwrap();
    symlink("set-1", scripted.at("home/versions/current")).unwrap();
    assert_eq!(scripted.open(), (None, None), "the app set itself up beside the install script's installation");

    let mised = Mac::new("app-beside-mise");
    let tool = mised.at("mise/installs/lithiumd");
    daemon_in(&tool.join("2026-12-22.9/bin"));
    symlink("2026-12-22.9", tool.join("latest")).unwrap();
    assert_eq!(mised.open(), (None, None), "the app set itself up beside mise's installation");
}
