//! The Mac app as the owner of an installation, with the real install script in a stand-in for the app. The app asks
//! the script to set it up each time it opens, which takes over an installation another owner holds, so what that
//! must not end unasked is tested here. It asks the script for its update too, which must change nothing unless the
//! download is the same app.

#![cfg(unix)]

use lithium_testing::{TestFolder, program};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Stands in for a daemon: it says what it is as a package does, with the version beside it where there is one, and
/// what its removal would end, which is the work beside it. Whatever else it is asked, it notes beside itself.
const DAEMON: &str = r#"#!/bin/sh
here=$(dirname "$0")
case "$*" in
    --package-info) echo "lithiumd $(cat "$here/version" 2>/dev/null || echo 0.30.1) 1 1" ;;
    --update-channel) echo stable ;;
    "uninstall --help") echo "  --keep-service" ;;
    "uninstall --keep-service --dry-run")
        echo "Local data in $LITHIUM_HOME will be kept."
        [ ! -f "$here/work" ] || cat "$here/work" ;;
    *) echo "$*" >> "$here/asked" ;;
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

/// What an open of the app came to.
struct Opened {
    /// The status the install script ended with.
    status: Option<i32>,
    said: String,
    /// What was asked of the app's own daemon.
    asked: Option<String>,
    /// Where the command a person types leads.
    command: Option<PathBuf>,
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

    /// The install script's own folders hold Lithium in this home, and their daemon's folder.
    fn scripted(&self) -> PathBuf {
        let bin = self.at("home/versions/set-1/bin");
        daemon_in(&bin);
        std::fs::write(self.at("home/versions/set-1/components"), "stable stable-2026-12-22.9\n").unwrap();
        symlink("set-1", self.at("home/versions/current")).unwrap();
        bin
    }

    /// The app opens, its person having `agreed` to what a move ends or not been asked.
    fn open(&self, agreed: bool) -> Opened {
        let set = self.at("Applications/Lithium.app/Contents/Resources");
        let opened = Command::new("sh")
            .current_dir(&set)
            .args(["./install.sh", "app"])
            .args(agreed.then_some("--migrate"))
            .env("HOME", self.folder.path())
            .env("LITHIUM_HOME", self.at("home"))
            .env("LITHIUM_INSTALL_BIN_DIR", self.at("bin"))
            .env("LITHIUM_SERVICE", "lithiumd-test")
            .env("MISE_DATA_DIR", self.at("mise"))
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .unwrap();
        Opened {
            status: opened.status.code(),
            said: String::from_utf8_lossy(&opened.stdout).into_owned() + &String::from_utf8_lossy(&opened.stderr),
            asked: std::fs::read_to_string(set.join("bin/asked")).ok(),
            command: std::fs::read_link(self.at("bin/lithium")).ok(),
        }
    }
}

#[test]
fn the_app_takes_an_installation_over_unasked_only_where_that_ends_no_work() {
    let alone = Mac::new("app-alone");
    let opened = alone.open(false);
    assert_eq!((opened.status, opened.asked.as_deref()), (Some(0), Some("service install\n")), "{}", opened.said);
    assert!(opened.command.is_some_and(|leads| leads.ends_with("Lithium.app/Contents/Resources/bin/lithium")));

    let working = Mac::new("app-beside-work");
    let theirs = working.scripted();
    std::fs::write(theirs.join("work"), "Stopping the daemon ends 1 active turn.\n  A thread\n").unwrap();
    let opened = working.open(false);
    assert_eq!(opened.status, Some(3), "the app was not told to ask its person: {}", opened.said);
    assert_eq!(opened.said, "Stopping the daemon ends 1 active turn.\n  A thread\n");
    assert!(!theirs.join("asked").exists(), "the installation was asked to remove itself, which ends work, unasked");
    assert_eq!((opened.asked, opened.command), (None, None), "the app set itself up beside a running installation");

    let opened = working.open(true);
    assert_eq!(opened.status, Some(0), "{}", opened.said);
    assert_eq!(std::fs::read_to_string(theirs.join("asked")).unwrap(), "uninstall --keep-service --yes\n");
    assert!(opened.command.is_some(), "the app did not link its command once it held Lithium");

    let idle = Mac::new("app-beside-idle");
    let theirs = idle.scripted();
    let opened = idle.open(false);
    assert_eq!(opened.status, Some(0), "{}", opened.said);
    assert_eq!(std::fs::read_to_string(theirs.join("asked")).unwrap(), "uninstall --keep-service --yes\n");
}

#[test]
fn the_app_takes_no_newer_daemons_place() {
    let older = Mac::new("app-older");
    let theirs = older.scripted();
    std::fs::write(theirs.join("version"), "0.31.0-build.4").unwrap();

    let opened = older.open(true);

    assert_eq!(opened.status, Some(1), "{}", opened.said);
    assert!(opened.said.contains("newer than this app's 0.30.1"), "{}", opened.said);
    assert!(!theirs.join("asked").exists(), "a newer daemon was asked to remove itself for an older one");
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
