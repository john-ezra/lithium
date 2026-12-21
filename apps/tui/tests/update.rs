#![cfg(unix)]

use lithium_testing::TestFolder;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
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
        assert_eq!(fs::read_link(versions.join("current")).unwrap(), Path::new(expected));
    }
}

/// Serve all three archives locally. Each program only answers.
#[cfg(target_os = "linux")]
fn publish(release: &Path, version: &str) {
    let platform = if cfg!(target_arch = "aarch64") { "linux-arm64" } else { "linux-x64" };
    let made = release.join(format!("v{version}"));
    let (lithium, app) = (format!("lithium-{version}-{platform}"), made.join("app"));
    for program in
        [made.join(&lithium).join("bin/lithium"), made.join(&lithium).join("bin/lithiumd"), app.join("bin/lithium-gui")]
    {
        fs::create_dir_all(program.parent().unwrap()).unwrap();
        fs::write(&program, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/../../install.sh"), made.join(&lithium).join("install.sh")).unwrap();
    fs::create_dir_all(app.join("lib/lithium-gui")).unwrap();
    fs::write(app.join("lib/lithium-gui/LICENSE.md"), "").unwrap();
    let daemon = format!("lithiumd-{version}-{platform}");
    fs::create_dir_all(made.join(&daemon).join("bin")).unwrap();
    for file in ["bin/lithiumd", "install.sh"] {
        fs::copy(made.join(&lithium).join(file), made.join(&daemon).join(file)).unwrap();
    }
    // The app's archive holds no folder of its own name.
    for (name, from, parts) in [
        (lithium.clone(), made.clone(), vec![lithium]),
        (daemon.clone(), made.clone(), vec![daemon]),
        (format!("lithium-gui-{version}-{platform}"), app, vec!["lib".into(), "bin".into()]),
    ] {
        let archive = made.join(format!("{name}.tar.gz"));
        assert!(
            Command::new("tar").arg("-czf").arg(&archive).arg("-C").arg(from).args(parts).status().unwrap().success()
        );
        let summed =
            Command::new("sh").args(["-c", r#"sha256sum < "$1" | cut -d' ' -f1"#, "sh"]).arg(&archive).output();
        let sum = String::from_utf8(summed.unwrap().stdout).unwrap();
        fs::write(made.join(format!("{name}.tar.gz.sha256")), format!("{}  {name}.tar.gz\n", sum.trim())).unwrap();
    }
}

#[cfg(target_os = "linux")]
#[test]
fn an_update_preserves_the_installed_interfaces() {
    let folder = TestFolder::new("app", 16);
    let release = folder.path().join("release");
    publish(&release, "0.30.0");
    publish(&release, "0.31.0");
    // GitHub's answer for the newest release; every file comes from the release folder.
    let curl = String::from_utf8(Command::new("sh").args(["-c", "command -v curl"]).output().unwrap().stdout).unwrap();
    let asked = format!(
        "case \"$*\" in\n*/releases/latest*) echo '{{\"tag_name\":\"v0.31.0\"}}' ;;\n*) exec {} \"$@\" ;;\nesac\n",
        curl.trim()
    );
    fs::write(folder.path().join("curl"), format!("#!/bin/sh\n{asked}")).unwrap();
    fs::set_permissions(folder.path().join("curl"), fs::Permissions::from_mode(0o755)).unwrap();

    for mode in ["app", "install", "headless", "both"] {
        let home = folder.path().join(mode);
        let run = |program: &Path| {
            let mut command = Command::new(program);
            command
                .env_clear()
                .env("PATH", lithium_testing::path_with(folder.path()))
                .env("HOME", &home)
                .env("LITHIUM_HOME", &home)
                .env("LITHIUM_INSTALL_BIN_DIR", home.join("bin"))
                .env("LITHIUM_SOCKET", folder.socket("daemon.sock"))
                .env("LITHIUM_RELEASE_BASE_URL", format!("file://{}", release.display()));
            command
        };
        let install = |option| {
            let installed = run(Path::new("sh"))
                .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../../install.sh"))
                .arg(option)
                .env("LITHIUM_VERSION", "0.30.0")
                .output()
                .unwrap();
            assert!(installed.status.success(), "{}", String::from_utf8_lossy(&installed.stderr));
        };
        let terminal = matches!(mode, "install" | "both");
        let desktop = matches!(mode, "app" | "both");
        if mode == "both" {
            install("install");
            install("app");
        } else {
            install(mode);
        }
        let versions = home.join("versions");
        let check = || {
            assert!(home.join("bin/lithiumd").exists());
            for (program, expected) in [("lithium", terminal), ("lithium-gui", desktop)] {
                assert_eq!(home.join("bin").join(program).exists(), expected, "{mode} command {program}");
                assert_eq!(versions.join("current/bin").join(program).exists(), expected, "{mode} program {program}");
            }
        };
        check();
        let current = versions.join("current");
        if terminal {
            let lithium = current.join("bin/lithium");
            fs::copy(env!("CARGO_BIN_EXE_lithium"), &lithium).unwrap();
            assert!(run(&lithium).arg("update").status().unwrap().success());
        } else {
            assert!(run(Path::new("sh")).arg(current.join("install.sh")).arg("upgrade").status().unwrap().success());
        }
        assert_eq!(fs::read_link(versions.join("current")).unwrap(), Path::new("0.31.0"));
        check();
    }
}
