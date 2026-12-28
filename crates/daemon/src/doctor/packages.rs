use super::{Report, WITHIN, line};
use lithium_protocol::machines::MACHINES_VERSION;
use lithium_protocol::{PACKAGE_VERSION, PROTOCOL_VERSION, canonical, started_as};
use lithium_update::{Installer, PROGRAMS, command_name};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;
use tokio::time::timeout;

/// The Mac app is one sealed thing, so a fault in any part of it is put right by another copy of the whole.
const REPLACE_APP: &str = "Replace the Lithium app with a new copy.";

pub(super) async fn check(report: &mut Report) {
    let Ok(program) = std::env::current_exe().and_then(canonical) else {
        report.problem("Cannot locate this copy of lithiumd.", "Check the command that started it.");
        return;
    };
    let Some(installer) = Installer::at(&program) else {
        line("Info", &format!("Standalone program  {}", program.display()));
        return;
    };
    // Where an owner keeps a record of its packages, and how a damaged installation is put right. mise keeps none.
    let recorded = match &installer {
        Installer::Script { .. } => Some((
            "versions/current/components",
            "Check which lithiumd is on PATH. Restore the matching version set from backup if damaged.",
        )),
        Installer::App { app } => {
            line("Info", &format!("Lithium app  {}", app.display()));
            Some(("the app", REPLACE_APP))
        }
        Installer::MisePackages { .. } => None,
        Installer::Mise { .. } => return,
    };
    let manifest = match recorded {
        Some((record, repair)) => {
            let installed = match installer.components() {
                Ok(Some(installed)) => installed,
                _ => {
                    report.problem(&format!("Cannot read a compatible set of packages from {record}."), repair);
                    return;
                }
            };
            if installed.daemon() != PACKAGE_VERSION
                || (installed.threads, installed.machines) != (PROTOCOL_VERSION, MACHINES_VERSION)
            {
                report.problem("This lithiumd does not match the installed package information.", repair);
            }
            Some(installed)
        }
        None => None,
    };
    // The folder of the user's that commands are linked into, and which: the install script links every program, and
    // the Mac app the one a person types. mise puts its own on PATH.
    let linked: Option<(PathBuf, &[&str])> = match &installer {
        Installer::Script { .. } => command_folder().map(|bin| (bin, &PROGRAMS[..])),
        Installer::App { app } => app_command_folder(app).map(|bin| (bin, &["lithium"][..])),
        Installer::MisePackages { .. } | Installer::Mise { .. } => None,
    };
    let without_desktop =
        format!("Run '{} uninstall --desktop' to remove just the desktop app, then reinstall it.", command_name());
    for name in PROGRAMS {
        let expected = manifest.as_ref().and_then(|installed| installed.version(name));
        if manifest.is_some() && expected.is_none() {
            continue;
        }
        let remedy = match name {
            _ if matches!(installer, Installer::App { .. }) => REPLACE_APP,
            _ if manifest.is_none() => "Check your mise selection and reinstall the affected Lithium tool with mise.",
            // `lithium` may not start.
            "lithium" => "Run 'lithiumd uninstall --tui' to remove just the terminal app, then reinstall it.",
            "lithium-gui" => &without_desktop,
            _ => "Check the daemon package and the versions/current link.",
        };
        let path = match installer.program(name) {
            Ok(path) => path,
            Err(_) if name != "lithiumd" && manifest.is_none() => continue,
            Err(why) => {
                report.problem(&why, remedy);
                continue;
            }
        };
        if let Some((bin, names)) = &linked
            && names.contains(&name)
            && path.is_file()
        {
            let command = bin.join(name);
            if !matches!((canonical(&command), canonical(&path)), (Ok(a), Ok(b)) if a == b) {
                let restore = match installer {
                    Installer::App { .. } => {
                        "Open the Lithium app, which links its command. It replaces nothing else of that name: move \
                         that away first."
                    }
                    _ => "Check LITHIUM_INSTALL_BIN_DIR and run the installer again to restore missing command links.",
                };
                report.problem(&format!("{} does not point to the selected {name}.", command.display()), restore);
            } else if matches!(installer, Installer::App { .. }) {
                off_path(bin, name);
            }
        }
        if name == "lithiumd" {
            if !canonical(&path).is_ok_and(|path| path == program) {
                report.problem(
                    "This lithiumd is not the selected daemon.",
                    "Check the lithiumd command on PATH and run the selected version.",
                );
            }
            continue;
        }
        match package(&path, name, expected).await {
            Ok(version) => line("OK", &format!("{name} {version}")),
            Err(why) => report.problem(&format!("{name} at {} {why}", path.display()), remedy),
        }
    }
}

fn command_folder() -> Option<PathBuf> {
    if let Some(bin) = std::env::var_os("LITHIUM_INSTALL_BIN_DIR").filter(|bin| !bin.is_empty()) {
        return Some(bin.into());
    }
    Some(started_as().ok()?.parent()?.to_owned())
}

/// Where the Mac app links its command: the folder the install script links into. `lithium` names the folder it was
/// started from, which is no folder of the user's where that is the app itself.
fn app_command_folder(app: &Path) -> Option<PathBuf> {
    let chosen = std::env::var_os("LITHIUM_INSTALL_BIN_DIR").filter(|bin| !bin.is_empty()).map(PathBuf::from);
    let chosen = chosen.filter(|bin| !canonical(bin).is_ok_and(|bin| bin.starts_with(app)));
    chosen.or_else(|| Some(lithium_protocol::home()?.join(".local/bin")))
}

/// Says how a terminal comes to find `name` where its link's folder is not on `PATH`. The app changes no shell's
/// startup file, so the line is the person's to add.
fn off_path(bin: &Path, name: &str) {
    let path = std::env::var_os("PATH").unwrap_or_default();
    if std::env::split_paths(&path).any(|folder| folder == bin) {
        return;
    }
    let shell = std::env::var_os("SHELL").map(PathBuf::from);
    let add = match shell.as_deref().and_then(Path::file_name).and_then(|shell| shell.to_str()) {
        Some("zsh") => {
            format!("Add this line to ~/.zshrc, then open a new terminal: export PATH=\"$PATH:{}\"", bin.display())
        }
        Some("fish") => format!("Run this, then open a new terminal: fish_add_path --append --path {}", bin.display()),
        _ => format!("Add {} to PATH in the startup file of your shell, then open a new terminal.", bin.display()),
    };
    line("Info", &format!("{} is not on PATH, so a terminal does not find {name} by name.", bin.display()));
    line("", &add);
}

async fn package(path: &Path, name: &str, expected: Option<&str>) -> Result<String, String> {
    let mut command = Command::new(path);
    command.arg("--package-info").stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    let output = timeout(WITHIN, command.output())
        .await
        .map_err(|_| "did not answer.".to_owned())?
        .map_err(|e| format!("cannot start ({e})."))?;
    let info = String::from_utf8_lossy(&output.stdout);
    let fields = info.split_ascii_whitespace().collect::<Vec<_>>();
    if let [package, version, threads, machines] = fields[..]
        && output.status.success()
        && package == name
        && semver::Version::parse(version).is_ok()
    {
        if expected.is_some_and(|wanted| wanted != version) {
            return Err(format!("reports version {version} instead of the installed version."));
        }
        if threads.parse() != Ok(PROTOCOL_VERSION) || machines.parse() != Ok(MACHINES_VERSION) {
            return Err("uses incompatible protocols.".to_owned());
        }
        return Ok(version.to_owned());
    }
    Err("did not report valid package information.".to_owned())
}
