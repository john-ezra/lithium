#![cfg(unix)]

use lithium_testing::TestFolder;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::Command;

/// A copy of the interface that can be started at once. `cp` makes it, since no program starts while anything has its
/// file open for writing: a file this process wrote would stay open in any child that another test's thread forked
/// meanwhile, until that child started its own program, and starting the copy before then fails with "Text file busy".
fn copy_interface(to: &Path) {
    assert!(Command::new("cp").arg(env!("CARGO_BIN_EXE_lithium")).arg(to).status().unwrap().success());
}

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
    copy_interface(&program);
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

/// The login service's file names the daemon by the path it was reached by. A set's own folder goes once an update has
/// replaced it, and the service would then start nothing at the next login.
#[test]
fn the_login_service_is_installed_by_a_path_that_an_update_keeps() {
    let folder = TestFolder::new("lithium-service", 0);
    let set = folder.path().join("versions/set-1/bin");
    fs::create_dir_all(&set).unwrap();
    copy_interface(&set.join("lithium"));
    lithium_testing::program(&set, "lithiumd", "#!/bin/sh\necho \"$0 $*\"\n");
    symlink("set-1", folder.path().join("versions/current")).unwrap();
    let commands = folder.path().join("bin");
    fs::create_dir(&commands).unwrap();
    for name in ["lithium", "lithiumd"] {
        symlink(folder.path().join("versions/current/bin").join(name), commands.join(name)).unwrap();
    }

    let reached = Command::new(commands.join("lithium")).args(["service", "install"]).output().unwrap();

    let expected = format!("{} service install\n", commands.join("lithiumd").display());
    assert_eq!(String::from_utf8(reached.stdout).unwrap(), expected);
}

/// A local release with an independently versioned daemon and two interfaces.
#[cfg(target_os = "linux")]
fn publish(release: &Path, tag: &str, patch: u32) -> std::path::PathBuf {
    let platform = if cfg!(target_arch = "aarch64") { "linux-arm64" } else { "linux-x64" };
    let made = release.join(tag);
    let download = made.join("desktop");
    let mut index = format!("stable {tag}\n");
    for (name, minor) in [("lithiumd", 30), ("lithium", 31), ("lithium-gui", 1)] {
        let version = format!("0.{minor}.{patch}");
        let folder = format!("{name}-{version}-{platform}");
        let root = made.join(&folder);
        for dir in ["bin", "licenses", "lib/lithium-gui", "lib/opentui"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        fs::write(root.join("LICENSE.md"), "").unwrap();
        if name == "lithiumd" {
            fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/../../install.sh"), root.join("install.sh")).unwrap();
        }
        let info = format!("{name} {version} 1 1");
        lithium_testing::program(
            &root.join("bin"),
            name,
            &format!("#!/bin/sh\ncase $1 in --update-channel) echo stable ;; --package-info) echo '{info}' ;; esac\n"),
        );
        let archive = made.join(format!("{folder}.tar.gz"));
        assert!(
            Command::new("tar").arg("-czf").arg(&archive).arg("-C").arg(&made).arg(&folder).status().unwrap().success()
        );
        let sum = Command::new("sha256sum").arg(&archive).output().unwrap();
        let sum = String::from_utf8(sum.stdout).unwrap();
        index.push_str(&format!("{info} {platform} {} {patch}\n", &sum[..64]));
        // The desktop download adds the app to the unpacked daemon package.
        if name == "lithiumd" {
            fs::rename(root, &download).unwrap();
        } else if name == "lithium-gui" {
            fs::copy(root.join("bin/lithium-gui"), download.join("bin/Install Lithium")).unwrap();
        }
    }
    fs::write(made.join("components"), &index).unwrap();
    fs::write(download.join("components"), index).unwrap();
    download
}

#[cfg(target_os = "linux")]
#[test]
fn an_update_preserves_the_installed_interfaces() {
    let folder = TestFolder::new("app", 16);
    let release = folder.path().join("release");
    let first = "stable-2026-12-21.1";
    let next = "stable-2026-12-21.2";
    let download = publish(&release, first, 1);
    publish(&release, next, 2);
    for mode in ["app", "install", "headless", "both"] {
        let home = folder.path().join(mode);
        let current = home.join("versions/current");
        let run = |script: &Path, tag, action, expected: &str| {
            let mut command = Command::new("sh");
            if action == "app" {
                command.current_dir(&download).args(["./install.sh", "desktop-install", "--no-service"]);
            } else {
                command.arg(script).arg(action);
            }
            let output = command
                .env_clear()
                .env("PATH", lithium_testing::path_with(folder.path()))
                .env("HOME", &home)
                .env("LITHIUM_HOME", &home)
                .env("LITHIUM_INSTALL_BIN_DIR", home.join("bin"))
                .env("LITHIUM_RELEASE_BASE_URL", format!("file://{}", release.display()))
                .env("LITHIUM_RELEASE_TAG", tag)
                .env("LITHIUM_EXPECTED_COMPONENTS", expected)
                .output()
                .unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
            String::from_utf8(output.stdout).unwrap()
        };
        let script = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../install.sh"));
        if mode == "both" {
            run(script, first, "install", "");
            run(script, first, "app", "");
        } else {
            run(script, first, mode, "");
        }
        let installed = current.join("install.sh");
        let plan = run(&installed, next, "plan", "");
        run(&installed, next, "upgrade", plan.trim_end());
        for (program, expected) in [
            ("lithiumd", true),
            ("lithium", matches!(mode, "install" | "both")),
            ("lithium-gui", matches!(mode, "app" | "both")),
        ] {
            let command = home.join("bin").join(program);
            assert_eq!(command.exists(), expected, "{mode} command {program}");
            assert_eq!(current.join("bin").join(program).exists(), expected, "{mode} program {program}");
            if expected {
                let answered = Command::new(command).arg("--package-info").output().unwrap();
                assert!(String::from_utf8(answered.stdout).unwrap().contains(".2 1 1"));
            }
        }
    }
}

/// An unattended installation for someone who logs in with bash and whose folder of commands is off `PATH`.
#[cfg(target_os = "linux")]
fn install_unattended(folder: &TestFolder, home: &Path, options: &[&str]) {
    let release = folder.path().join("release");
    let tag = "stable-2026-12-21.1";
    publish(&release, tag, 1);
    let output = Command::new("sh")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../../install.sh"))
        .args(["--no-service", "--tui"])
        .args(options)
        .env_clear()
        .env("PATH", lithium_testing::path_with(folder.path()))
        .env("HOME", home)
        .env("SHELL", "/bin/bash")
        .env("LITHIUM_HOME", home.join(".lithium"))
        .env("LITHIUM_INSTALL_BIN_DIR", home.join("bin"))
        .env("LITHIUM_RELEASE_BASE_URL", format!("file://{}", release.display()))
        .env("LITHIUM_RELEASE_TAG", tag)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

#[cfg(target_os = "linux")]
#[test]
fn an_unattended_install_leaves_the_shell_startup_file_alone_unless_asked() {
    let folder = TestFolder::new("unasked", 16);
    let home = folder.path().join("home");
    fs::create_dir(&home).unwrap();
    let startup = home.join(".bashrc");
    fs::write(&startup, "export KEPT=1").unwrap();
    install_unattended(&folder, &home, &[]);
    assert_eq!(fs::read_to_string(&startup).unwrap(), "export KEPT=1");
}

#[cfg(target_os = "linux")]
#[test]
fn adding_the_commands_to_path_keeps_what_the_startup_file_held() {
    let folder = TestFolder::new("asked", 16);
    let home = folder.path().join("home");
    fs::create_dir(&home).unwrap();
    // Without a final newline, so that a line joined to the last one would show.
    fs::write(home.join(".bashrc"), "export KEPT=1").unwrap();
    install_unattended(&folder, &home, &["--path"]);
    let shell = Command::new("sh")
        .args(["-c", r#". "$HOME/.bashrc" && printf '%s %s' "$KEPT" "$PATH""#])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &home)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(shell.stdout).unwrap(), format!("1 /usr/bin:/bin:{}/bin", home.display()));
}
