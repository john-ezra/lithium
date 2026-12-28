//! The Mac app as the owner of an installation, with the real install script in a stand-in for the app. The app asks
//! the script to set it up each time it opens, with nobody asked, so what it must leave alone is tested here. It asks
//! the script for its update too, which must change nothing unless the download is the same app.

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

/// An update replaces the whole app, which only a Mac signs.
#[cfg(target_os = "macos")]
mod update {
    use lithium_testing::TestFolder;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    const RELEASE: &str = "stable-2026-12-22.10";

    fn run(command: &mut Command) -> String {
        let output = command.output().unwrap();
        assert!(output.status.success(), "{command:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    }

    /// The rows a release has for this platform, as a set's record and a release's index hold them.
    fn record(tag: &str, interface: &str) -> String {
        let row = |name, version| format!("{name} {version} 1 1 macos-arm64 {} 1\n", "0".repeat(64));
        format!(
            "stable {tag}\n{}{}{}",
            row("lithiumd", "0.30.1"),
            row("lithium", interface),
            row("lithium-gui", interface)
        )
    }

    /// An app that carries `record`, signed ad hoc under `identifier`, which makes it an app of its own to macOS: no
    /// other is the same app by its signature.
    fn app(at: &Path, identifier: &str, record: &str) {
        let (programs, set) = (at.join("Contents/MacOS"), at.join("Contents/Resources"));
        std::fs::create_dir_all(&programs).unwrap();
        std::fs::create_dir_all(set.join("bin")).unwrap();
        std::fs::copy("/usr/bin/true", programs.join("lithium-gui")).unwrap();
        std::os::unix::fs::symlink("../../MacOS/lithium-gui", set.join("bin/lithium-gui")).unwrap();
        std::fs::copy("/usr/bin/true", set.join("bin/lithium")).unwrap();
        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/../../install.sh"), set.join("install.sh")).unwrap();
        std::fs::write(set.join("components"), record).unwrap();
        let plist = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\
             <key>CFBundleIdentifier</key><string>{identifier}</string>\
             <key>CFBundleExecutable</key><string>lithium-gui</string>\
             <key>CFBundlePackageType</key><string>APPL</string></dict></plist>\n"
        );
        std::fs::write(at.join("Contents/Info.plist"), plist).unwrap();
        for code in [set.join("bin/lithium"), at.to_owned()] {
            run(Command::new("codesign").args(["--force", "--sign", "-"]).arg(code));
        }
    }

    /// Every file under `folder` with what it holds, and every link with where it leads.
    fn contents(folder: &Path, found: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            let path = entry.path();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                contents(&path, found);
            } else if kind.is_symlink() {
                found.insert(path.clone(), std::fs::read_link(&path).unwrap().into_os_string().into_encoded_bytes());
            } else {
                found.insert(path.clone(), std::fs::read(&path).unwrap());
            }
        }
    }

    #[test]
    fn a_download_that_is_another_app_replaces_nothing() {
        let folder = TestFolder::new("app-update", 0);
        let root = lithium_protocol::canonical(folder.path()).unwrap();
        let (installed, home) = (root.join("Applications/Lithium.app"), root.join("home/.lithium"));
        app(&installed, "null.lithium.test", &record("stable-2026-12-22.9", "0.31.1"));
        // The release holds an app with the record it promises and a whole archive, which someone else signed.
        let offered = record(RELEASE, "0.31.2");
        let download = root.join("staged/lithium-desktop-macos-arm64");
        app(&download.join("Lithium.app"), "null.lithium.other", &offered);
        let release = root.join("release").join(RELEASE);
        std::fs::create_dir_all(&release).unwrap();
        std::fs::write(release.join("components"), &offered).unwrap();
        let archive = release.join("lithium-desktop-macos-arm64.tar.gz");
        run(Command::new("tar").arg("-czf").arg(&archive).arg("-C").arg(root.join("staged")).arg("."));
        let digest = run(Command::new("shasum").args(["-a", "256"]).arg(&archive));
        std::fs::write(release.join("lithium-desktop-macos-arm64.tar.gz.sha256"), digest).unwrap();

        let script = |action: &str| {
            let mut script = Command::new("sh");
            script.current_dir(installed.join("Contents/Resources")).args(["./install.sh", "app", action, "--stable"]);
            script.env_clear().env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin").env("HOME", root.join("home"));
            script.env("LITHIUM_HOME", &home).env("LITHIUM_INSTALL_BIN_DIR", root.join("home/bin"));
            script.env("LITHIUM_RELEASE_BASE_URL", format!("file://{}", root.join("release").display()));
            script.env("LITHIUM_RELEASE_TAG", RELEASE);
            script
        };
        let proposed = run(&mut script("plan"));
        assert_eq!(proposed, offered, "the app was not offered the release's whole record");
        let mut before = BTreeMap::new();
        contents(&installed, &mut before);

        let refused = script("upgrade").env("LITHIUM_EXPECTED_COMPONENTS", proposed.trim_end()).output().unwrap();

        let why = String::from_utf8_lossy(&refused.stderr);
        assert!(
            !refused.status.success() && why.contains("signed"),
            "another app was not refused for its signature: {why}"
        );
        let mut after = BTreeMap::new();
        contents(&installed, &mut after);
        assert!(before == after, "the installed app changed though the download was refused");
        let left: Vec<_> =
            std::fs::read_dir(&home).into_iter().flatten().flatten().map(|entry| entry.file_name()).collect();
        assert!(left.is_empty(), "a refused download left {left:?} in the home");
    }
}
