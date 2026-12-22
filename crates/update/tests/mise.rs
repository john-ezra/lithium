//! mise as the owner of Lithium's separate packages, with a stand-in for mise and the real install script. These
//! tests have a program of their own because they start programs: a set's lock, which the crate's own tests take,
//! stays held for a moment by each program started while it is.

#![cfg(unix)]

use lithium_protocol::canonical;
use lithium_protocol::machines::{Channel, PackageVersion};
use lithium_testing::TestFolder;
use lithium_update::{Installer, SCRIPT};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Stands in for mise beside its folders. It installs a package as mise does, a folder named for the release's date
/// with the tool's link moved to it, lists what the test says it would remove, and notes a removal asked for.
const MISE: &str = r#"#!/bin/sh
here=$(dirname "$0")
case $1 in
    install)
        tool=${2%@*} date=${2#*@}
        mkdir -p "$here/installs/$tool/$date/bin"
        info=$(awk -v tool="$tool" '$1 == tool { print $1, $2, $3, $4 }' "$here/release/stable-$date/components")
        printf '#!/bin/sh\necho %s\n' "$info" > "$here/installs/$tool/$date/bin/$tool"
        chmod +x "$here/installs/$tool/$date/bin/$tool"
        cp "$here/install.sh" "$here/installs/$tool/$date/"
        ln -sfn "$date" "$here/installs/$tool/latest" ;;
    ls) cat "$here/prunable" ;;
    prune) echo "$*" > "$here/pruned" ;;
esac
"#;

/// A program started while another test writes its stand-in keeps that file open, and the system then refuses to
/// run it. So one test runs at a time.
static ALONE: Mutex<()> = Mutex::new(());

struct Mise {
    folder: TestFolder,
    program: PathBuf,
    platform: &'static str,
    _alone: MutexGuard<'static, ()>,
}

impl Mise {
    /// With two releases of one day, the later of which changes the terminal interface alone. Only as numbers does
    /// the second's date come after the first's, as mise orders them and as an update must. `None` where no release
    /// is built for this system, which the install script plans nothing for.
    fn new(name: &str) -> Option<Self> {
        let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("linux", "x86_64") => "linux-x64",
            ("linux", "aarch64") => "linux-arm64",
            ("macos", "aarch64") => "macos-arm64",
            _ => return None,
        };
        let alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        let folder = TestFolder::new(name, 0);
        let release = folder.path().join("release");
        for (revision, date, interface) in [(1, "2026-12-22.9", "0.31.1"), (2, "2026-12-22.10", "0.31.2")] {
            let row = |name, version| format!("{name} {version} 1 1 {platform} {} {revision}\n", "0".repeat(64));
            let rows = format!("stable stable-{date}\n{}{}", row("lithiumd", "0.30.1"), row("lithium", interface));
            std::fs::create_dir_all(release.join(format!("stable-{date}"))).unwrap();
            std::fs::write(release.join(format!("stable-{date}/components")), rows).unwrap();
        }
        // The daemon's package brings the install script, here told where the releases are.
        let script = format!(
            "LITHIUM_RELEASE_BASE_URL=file://{} LITHIUM_RELEASE_TAG=stable-2026-12-22.10 exec sh {}/../../install.sh \"$@\"\n",
            release.display(),
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::write(folder.path().join(SCRIPT), script).unwrap();
        let program = lithium_testing::program(folder.path(), "mise", MISE);
        Some(Self { folder, program, platform, _alone: alone })
    }

    fn install(&self, package: &str) {
        assert!(Command::new(&self.program).args(["install", package]).status().unwrap().success());
    }

    fn installer(&self) -> Installer {
        let daemon = canonical(self.folder.path().join("installs/lithiumd/latest/bin/lithiumd")).unwrap();
        Installer::of(&self.program, &daemon).unwrap()
    }
}

#[test]
fn an_update_installs_only_the_packages_a_release_changes() {
    let Some(mise) = Mise::new("mise-update") else { return };
    mise.install("lithiumd@2026-12-22.9");
    mise.install("lithium@2026-12-22.9");
    let installer = mise.installer();
    let before = installer.components().unwrap().expect("mise's packages are separate");

    let proposed = installer.plan(Channel::Stable).unwrap();
    let changed = PackageVersion { name: "lithium".into(), version: "0.31.2".into() };
    assert_eq!(proposed.changes_from(&before).unwrap(), [changed]);
    installer.install(&proposed).unwrap();

    assert_eq!(installer.components().unwrap().unwrap().versions, proposed.versions);
    let daemons = mise.folder.path().join("installs/lithiumd");
    assert!(!daemons.join("2026-12-22.10").exists(), "the daemon was installed again though it did not change");
}

#[test]
fn cleanup_removes_nothing_where_mise_would_remove_a_version_in_use() {
    let Some(mise) = Mise::new("mise-cleanup") else { return };
    mise.install("lithiumd@2026-12-22.9");
    mise.install("lithiumd@2026-12-22.10");
    let installer = mise.installer();
    let (prunable, pruned) = (mise.folder.path().join("prunable"), mise.folder.path().join("pruned"));
    let listed = |dates: &[&str]| {
        let version = |date: &&str| {
            let folder = mise.folder.path().join("installs/lithiumd").join(date);
            format!(r#"{{"install_path":"{}"}}"#, folder.display())
        };
        format!("[{}]", dates.iter().map(version).collect::<Vec<_>>().join(","))
    };

    // As where mise's configuration no longer declares the tool.
    std::fs::write(&prunable, listed(&["2026-12-22.9", "2026-12-22.10"])).unwrap();
    assert!(installer.remove_unused(false).is_empty());
    assert!(!pruned.exists(), "mise was asked to remove versions though one is in use");

    std::fs::write(&prunable, listed(&["2026-12-22.9"])).unwrap();
    assert!(installer.remove_unused(false).is_empty());
    let asked = std::fs::read_to_string(&pruned).expect("mise was not asked to remove the earlier version");
    assert_eq!(asked, "prune --yes --tools lithiumd\n", "mise was asked for more than Lithium's own tools");
}

#[test]
fn a_move_takes_no_program_back_to_an_older_version() {
    let Some(mise) = Mise::new("mise-move-older") else { return };
    let folder = mise.folder.path();
    // The installer's own folders hold a daemon newer than the one in the release this run is to install from.
    let set = folder.join("lithium/versions/set-1");
    std::fs::create_dir_all(&set).unwrap();
    let row = format!("lithiumd 0.30.2 1 1 {} {} 3\n", mise.platform, "0".repeat(64));
    std::fs::write(set.join("components"), format!("stable stable-2026-12-23.1\n{row}")).unwrap();
    std::os::unix::fs::symlink("set-1", folder.join("lithium/versions/current")).unwrap();

    let moved = Command::new("sh")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../../install.sh"))
        .args(["--mise", "--migrate"])
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", folder.display()))
        .env("HOME", folder)
        .env("LITHIUM_HOME", folder.join("lithium"))
        .env("MISE_DATA_DIR", folder)
        .env("LITHIUM_RELEASE_BASE_URL", format!("file://{}", folder.join("release").display()))
        .env("LITHIUM_RELEASE_TAG", "stable-2026-12-22.10")
        .stdin(Stdio::null())
        .output()
        .unwrap();

    let said = String::from_utf8_lossy(&moved.stderr);
    assert!(!moved.status.success() && said.contains("older than the installed 0.30.2"), "{said}");
    assert!(!folder.join("installs").exists(), "mise was given a program though the move was refused");
}
