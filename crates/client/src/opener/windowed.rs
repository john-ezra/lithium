//! A file here opened in an editor by an app with a window and no terminal, as T3 Code's desktop app opens one: an
//! editor it knows by name, found where its installer puts it and started apart from the app, at the file and line.
//! An editor that draws in a terminal would have none to draw in, so `VISUAL` or `EDITOR` is followed only where it
//! names one of these; else the first of them found here, in T3 Code's order; else the desktop's own opener, which
//! opens the file with what the desktop chose for it and takes no line.

use super::{failure, platform};
use lithium_protocol::program_in;
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How an editor is given the line to open the file at.
#[derive(Clone, Copy)]
enum Line {
    /// `--goto path:line`, as VS Code and the editors built on it take it.
    Goto,
    /// `path:line`, as Zed takes it.
    Suffix,
    /// `--line N path`, as JetBrains' IDEs take it.
    Flag,
}

struct Known {
    name: &'static str,
    /// What starts it, the first looked for first.
    commands: &'static [&'static str],
    line: Line,
    /// Its app's names in a macOS Applications folder, where they are not its name.
    apps: &'static [&'static str],
}

const fn known(name: &'static str, commands: &'static [&'static str], line: Line) -> Known {
    Known { name, commands, line, apps: &[] }
}

/// T3 Code's editors, in its order, which is the order they are looked for in.
const KNOWN: &[Known] = &[
    known("Cursor", &["cursor"], Line::Goto),
    known("Trae", &["trae"], Line::Goto),
    known("Kiro", &["kiro"], Line::Goto),
    Known { apps: &["Visual Studio Code"], ..known("VS Code", &["code"], Line::Goto) },
    Known { apps: &["Visual Studio Code - Insiders"], ..known("VS Code Insiders", &["code-insiders"], Line::Goto) },
    known("VSCodium", &["codium"], Line::Goto),
    // Linux packages name it `zeditor`, as OpenZFS has `zed`.
    Known {
        apps: &["Zed", "Zed Preview", "Zed Nightly", "Zed Dev"],
        ..known("Zed", &["zeditor", "zed"], Line::Suffix)
    },
    Known { apps: &["Antigravity IDE"], ..known("Antigravity", &["antigravity-ide", "agy-ide"], Line::Goto) },
    Known {
        apps: &["IntelliJ IDEA", "IntelliJ IDEA CE", "IntelliJ IDEA Ultimate"],
        ..known("IntelliJ IDEA", &["idea"], Line::Flag)
    },
    known("Aqua", &["aqua"], Line::Flag),
    known("CLion", &["clion"], Line::Flag),
    known("DataGrip", &["datagrip"], Line::Flag),
    known("DataSpell", &["dataspell"], Line::Flag),
    known("GoLand", &["goland"], Line::Flag),
    known("PhpStorm", &["phpstorm"], Line::Flag),
    Known { apps: &["PyCharm", "PyCharm CE"], ..known("PyCharm", &["pycharm"], Line::Flag) },
    Known { apps: &["Rider", "JetBrains Rider"], ..known("Rider", &["rider"], Line::Flag) },
    known("RubyMine", &["rubymine"], Line::Flag),
    known("RustRover", &["rustrover"], Line::Flag),
    known("WebStorm", &["webstorm"], Line::Flag),
    known("Devin", &["devin-desktop"], Line::Goto),
];

/// Opens the file here in an editor apart from the caller, which has no terminal to lend one, and waits for what it
/// started to end: why the file did not open as asked, where it did not. It may run a found editor with `--version` to
/// tell it from a program of the same name, so it is called off the thread that draws.
pub fn edit_apart(path: &Path, line: Option<u32>) -> Option<String> {
    let (name, mut command, heeds_exit) = match chosen(path, line) {
        Ok(chosen) => chosen,
        Err(why) => return Some(why),
    };
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    platform::apart(&mut command);
    let ran = command.status();
    if !heeds_exit && ran.is_ok() {
        return None;
    }
    failure(&name, ran)
}

/// What opens the file, its name as said, and whether its exit code says whether it did.
fn chosen(path: &Path, line: Option<u32>) -> Result<(String, Command, bool), String> {
    let set = |variable| std::env::var(variable).ok().filter(|value: &String| !value.trim().is_empty());
    let settings = [("VISUAL", set("VISUAL")), ("EDITOR", set("EDITOR"))];
    let mut in_terminal = None;
    for (variable, setting) in settings {
        let Some(setting) = setting else { continue };
        match named(&setting) {
            Some(known) => {
                let mut command = platform::setting(&setting);
                command.args(at(known.line, path, line));
                return Ok((known.name.to_owned(), command, true));
            }
            None => _ = in_terminal.get_or_insert((variable, setting)),
        }
    }
    for known in KNOWN {
        if let Some((program, first)) = found(known) {
            let mut command = Command::new(program);
            command.args(first).args(at(known.line, path, line));
            return Ok((known.name.to_owned(), command, true));
        }
    }
    if let Some(opener) = desktop_opener() {
        let mut command = Command::new(&opener);
        command.arg(path);
        return Ok((platform::OPENER.to_owned(), command, platform::OPENER_EXIT_SAYS));
    }
    let set = in_terminal.map(|(variable, setting)| {
        let program = setting.split_whitespace().next().unwrap_or_default().to_owned();
        format!("{program}, your {variable}, is not started from a window, as it may need a terminal. ")
    });
    Err(format!(
        "{}No editor with a window of its own, such as VS Code, Zed or a JetBrains IDE, was found here, nor the \
         desktop's opener, {}, to open the file with.",
        set.unwrap_or_default(),
        platform::OPENER
    ))
}

/// The known editor a `VISUAL` or `EDITOR` setting starts, by its first word; any other is taken to need a terminal,
/// which it would wait for unseen.
fn named(setting: &str) -> Option<&'static Known> {
    let program = Path::new(setting.split_whitespace().next()?).file_name()?.to_str()?;
    let program = [".exe", ".cmd", ".bat", ".sh"].iter().find_map(|end| program.strip_suffix(end)).unwrap_or(program);
    KNOWN.iter().find(|known| known.commands.iter().any(|command| command.eq_ignore_ascii_case(program)))
}

/// The editor's program, where it is installed here, and the words it takes before the file's.
fn found(known: &Known) -> Option<(PathBuf, Vec<&'static str>)> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut folders: Vec<PathBuf> =
        std::env::var_os("PATH").map(|path| std::env::split_paths(&path).collect()).unwrap_or_default();
    folders.extend(INSTALLED.iter().map(|folder| match folder.strip_prefix("~/") {
        Some(within) => home.as_ref().map_or_else(|| PathBuf::from(folder), |home| home.join(within)),
        None => PathBuf::from(folder),
    }));
    let jetbrains = matches!(known.line, Line::Flag);
    if jetbrains && let Some(scripts) = toolbox(home.as_deref()) {
        folders.push(scripts);
    }
    let mut candidates: Vec<PathBuf> = known
        .commands
        .iter()
        .flat_map(|command| folders.iter().filter_map(move |folder| program_in(folder, command)))
        .collect();
    candidates.extend(in_apps(known, home.as_deref()));
    if jetbrains && cfg!(target_os = "linux") {
        let script = format!("{}.sh", known.commands[0]);
        candidates.extend(folders.iter().filter_map(|folder| program_in(folder, &script)));
    }
    let program = candidates.into_iter().find(|program| known.answers(program))?;
    // Kiro's own command starts the IDE only when told to, which the IDE's launcher needs not be.
    let first = if known.name == "Kiro" && !beside_its_app(&program) { vec!["ide"] } else { Vec::new() };
    Some((program, first))
}

impl Known {
    /// Whether the program is the editor and not another of its name: OpenZFS's event daemon is also `zed`, and the
    /// Cursor Agent command line installs a `cursor` that fails without the editor. Each is asked its version, as T3
    /// Code asks, for no longer than two seconds.
    fn answers(&self, program: &Path) -> bool {
        let named = program.file_name().and_then(|name| name.to_str());
        let begins = match (self.name, named) {
            ("Zed", Some("zed")) => "Zed",
            ("Cursor", Some("cursor")) if !cfg!(windows) => "",
            _ => return true,
        };
        let started = Command::new(program)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let Ok(mut child) = started else { return false };
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let mut said = Vec::new();
                    if let Some(out) = child.stdout.take() {
                        let _ = out.take(64).read_to_end(&mut said);
                    }
                    return status.success() && said.starts_with(begins.as_bytes());
                }
                Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
                // A slow first start after an update does not hide Cursor; Zed must say it is Zed.
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return begins.is_empty();
                }
                Err(_) => return false,
            }
        }
    }
}

/// Where installers put editors' commands on Linux, which an app started from the desktop may not have on `PATH`.
const INSTALLED: &[&str] =
    if cfg!(target_os = "linux") { &["~/.local/bin", "/usr/local/bin", "/usr/bin", "/snap/bin"] } else { &[] };

/// The editor's command within its app in a macOS Applications folder, as a version-named app too: Zed's as `cli`, a
/// JetBrains IDE's by its command, and the others' within the app's resources, as VS Code's.
fn in_apps(known: &Known, home: Option<&Path>) -> Vec<PathBuf> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    let names = if known.apps.is_empty() { &[known.name][..] } else { known.apps };
    let command = known.commands[0];
    let roots = home.map(|home| home.join("Applications")).into_iter().chain([PathBuf::from("/Applications")]);
    let mut found = Vec::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(&root) else { continue };
        let mut apps: Vec<String> =
            entries.flatten().filter_map(|entry| entry.file_name().into_string().ok()).collect();
        apps.retain(|app| names.iter().any(|name| app == &format!("{name}.app") || versioned(app, name)));
        // The app of the name itself before one of its versions.
        apps.sort_by_key(|app| !names.iter().any(|name| app == &format!("{name}.app")));
        for app in apps {
            let contents = root.join(app).join("Contents");
            match known.line {
                Line::Suffix => found.push(contents.join("MacOS/cli")),
                Line::Flag => found.push(contents.join("MacOS").join(command)),
                Line::Goto => found.extend([
                    contents.join("Resources/app/bin").join(command),
                    contents.join("Resources/app/bin/code"),
                ]),
            }
        }
    }
    found.retain(|program| program.is_file());
    found
}

/// Whether the app is the one named with a version after it, as JetBrains Toolbox names them: `PyCharm 2026.1.app`.
fn versioned(app: &str, name: &str) -> bool {
    let version =
        app.strip_prefix(name).and_then(|rest| rest.strip_prefix(' ')).and_then(|rest| rest.strip_suffix(".app"));
    version.is_some_and(|version| {
        version.starts_with(|c: char| c.is_ascii_digit()) && version.chars().all(|c| c.is_ascii_digit() || c == '.')
    })
}

/// JetBrains Toolbox's folder of commands, which it need not put on `PATH`.
fn toolbox(home: Option<&Path>) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        return Some(home?.join("Library/Application Support/JetBrains/Toolbox/scripts"));
    }
    if cfg!(windows) {
        return Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("JetBrains/Toolbox/scripts"));
    }
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).or_else(|| Some(home?.join(".local/share")))?;
    Some(data.join("JetBrains/Toolbox/scripts"))
}

/// Whether the program is an IDE's own launcher, in its `bin` beside or within the app's `resources/app`.
fn beside_its_app(program: &Path) -> bool {
    let real = std::fs::canonicalize(program).unwrap_or_else(|_| program.to_owned());
    let Some(install) = real.parent().and_then(Path::parent) else { return false };
    install.ends_with("resources/app") || install.join("resources/app").is_dir()
}

/// The desktop's opener, where this machine has one a window can use.
fn desktop_opener() -> Option<PathBuf> {
    if cfg!(windows) {
        return Some(PathBuf::from(platform::OPENER));
    }
    let graphical = ["DISPLAY", "WAYLAND_DISPLAY"]
        .iter()
        .any(|variable| std::env::var(variable).is_ok_and(|value| !value.trim().is_empty()));
    if !cfg!(target_os = "macos") && !graphical {
        return None;
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .find_map(|folder| program_in(&folder, platform::OPENER))
        .or_else(|| cfg!(target_os = "macos").then(|| PathBuf::from("/usr/bin/open")))
}

/// What the editor is given for the file and, where one is asked for and it can take one, the line.
fn at(style: Line, path: &Path, line: Option<u32>) -> Vec<OsString> {
    let plain = vec![path.as_os_str().to_owned()];
    let Some(line) = line else { return plain };
    let text = path.to_string_lossy();
    let mut joined = path.as_os_str().to_owned();
    joined.push(format!(":{line}"));
    match style {
        // VS Code reads every part between colons that is a number as a line, the file's own name included.
        Line::Goto if text.split(':').skip(1).any(|part| part.parse::<u64>().is_ok()) => plain,
        Line::Goto => vec!["--goto".into(), joined],
        // Zed opens a file of that very name before it reads a line, so a name such as `notes:2` opens as it is.
        Line::Suffix
            if text.split(':').skip(1).any(|part| part.parse::<u64>().is_ok()) || Path::new(&joined).exists() =>
        {
            plain
        }
        Line::Suffix => vec![joined],
        Line::Flag => vec!["--line".into(), line.to_string().into(), path.as_os_str().to_owned()],
    }
}

#[cfg(test)]
mod tests {
    use super::named;

    #[test]
    fn a_setting_is_followed_only_where_it_names_an_editor_with_a_window() {
        assert_eq!(named("code --wait").map(|known| known.name), Some("VS Code"));
        assert_eq!(named("/opt/zed/bin/zeditor").map(|known| known.name), Some("Zed"));
        for in_terminal in ["vi", "nvim", "nano", "emacs -nw", "hx"] {
            assert!(named(in_terminal).is_none(), "{in_terminal}");
        }
    }
}
