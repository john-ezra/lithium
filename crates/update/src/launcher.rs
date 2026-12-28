//! The desktop app's entry and icons in the user's XDG data directory. Both ways of uninstalling the app remove
//! them only where the entry starts the copy being removed.

use lithium_protocol::canonical;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub struct LauncherEntry {
    file: PathBuf,
    theme: PathBuf,
}

impl LauncherEntry {
    /// The desktop matches windows to the entry and the icon by this name.
    pub const APP_ID: &str = "lithium-gui";
    pub const ICON: &[u8] = include_bytes!("launcher/lithium-gui.svg");

    /// Where the XDG base directories put the user's own entries. `None` where the desktop lists no app by an entry,
    /// or the user's home is not known.
    pub fn of_this_user() -> Option<Self> {
        if cfg!(any(target_os = "macos", windows)) {
            return None;
        }
        let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|data| data.is_absolute());
        let data = data.or_else(|| Some(lithium_protocol::home()?.join(".local/share")))?;
        Some(Self {
            file: data.join("applications").join(format!("{}.desktop", Self::APP_ID)),
            theme: data.join("icons/hicolor"),
        })
    }

    pub fn file(&self) -> &Path {
        &self.file
    }

    pub fn icon(&self) -> PathBuf {
        self.theme.join("scalable/apps/lithium-gui.svg")
    }

    /// The website's mark and its favicon, whose heavier strokes survive at sixteen pixels.
    fn icons(&self) -> [(PathBuf, &'static [u8]); 2] {
        [
            (self.icon(), Self::ICON),
            (self.theme.join("16x16/apps/lithium-gui.png"), include_bytes!("launcher/lithium-gui-16.png")),
        ]
    }

    /// Desktops check the theme directory's modification time to decide whether a cached index still holds.
    fn icons_changed(&self) -> io::Result<()> {
        fs::File::open(&self.theme)?.set_modified(SystemTime::now())
    }

    fn entry(program: &Path) -> Result<String, String> {
        let named = program.to_str().filter(|path| !path.chars().any(char::is_control)).ok_or_else(|| {
            format!("{} cannot be written in a desktop entry: name it by a path of plain text", program.display())
        })?;
        Ok(format!(
            "[Desktop Entry]\nType=Application\nName=Lithium\nComment=Run coding agents across your machines\n\
             Exec={}\nTerminal=false\nCategories=Development;\nStartupWMClass={}\n",
            quoted(named),
            Self::APP_ID
        ))
    }

    pub fn write(&self, program: &Path) -> Result<(), String> {
        let text = format!("{}Icon={}\n", Self::entry(program)?, Self::APP_ID);
        // Launchers can look up the icon as soon as the entry appears.
        for (path, icon) in self.icons() {
            replace(&path, icon)?;
        }
        self.icons_changed().map_err(|error| format!("cannot refresh {}: {error}", self.theme.display()))?;
        replace(&self.file, text.as_bytes())
    }

    /// An upgrade switches the program behind a stable link without running `launcher install`. Only add the icon
    /// to an unchanged entry from before the icon shipped, preserving the link the user installed it through.
    pub fn add_icon(&self, this: &Path) -> Result<(), String> {
        if let Ok(text) = fs::read_to_string(&self.file)
            && !text.lines().any(|line| line.starts_with("Icon="))
            && let Some(program) = program_in(&text)
            && text == Self::entry(&program)?
            && canonical(&program).is_ok_and(|path| path == this)
        {
            self.write(&program)?;
        }
        Ok(())
    }

    /// The program the entry starts. `None` where there is no entry, or it is not one [`Self::write`] wrote.
    pub fn program(&self) -> Option<PathBuf> {
        program_in(&fs::read_to_string(&self.file).ok()?)
    }

    /// Leave a user's replacement icon alone.
    pub fn installed_icons(&self) -> Vec<PathBuf> {
        self.icons()
            .into_iter()
            .filter_map(|(path, icon)| fs::read(&path).is_ok_and(|bytes| bytes == icon).then_some(path))
            .collect()
    }

    pub fn remove(&self) -> io::Result<()> {
        let icons = self.installed_icons();
        if !icons.is_empty() {
            for icon in icons {
                fs::remove_file(icon)?;
            }
            self.icons_changed()?;
        }
        fs::remove_file(&self.file)
    }
}

fn program_in(text: &str) -> Option<PathBuf> {
    text.lines().find_map(|line| line.strip_prefix("Exec=")).and_then(unquoted).map(PathBuf::from)
}

fn replace(file: &Path, bytes: &[u8]) -> Result<(), String> {
    let folder = file.parent().ok_or("the file is in no folder")?;
    fs::create_dir_all(folder).map_err(|error| format!("cannot make {}: {error}", folder.display()))?;
    let incoming = folder.join(format!(".lithium-gui.{}", std::process::id()));
    fs::write(&incoming, bytes).and_then(|()| fs::rename(&incoming, file)).map_err(|error| {
        let _ = fs::remove_file(&incoming);
        format!("cannot write {}: {error}", file.display())
    })
}

/// An argument of `Exec` as the desktop entry specification has it: quoted, with `"`, `` ` ``, `$` and `\` escaped,
/// then `\` escaped again as a string's is, and `%` doubled, as it starts a field code.
fn quoted(argument: &str) -> String {
    let mut quoted = String::from("\"");
    for c in argument.chars() {
        match c {
            '\\' => quoted.push_str("\\\\\\\\"),
            '"' | '`' | '$' => {
                quoted.push_str("\\\\");
                quoted.push(c);
            }
            '%' => quoted.push_str("%%"),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// The first argument of an `Exec` that [`quoted`] wrote.
fn unquoted(exec: &str) -> Option<String> {
    let mut rest = exec.strip_prefix('"')?.chars();
    let mut argument = String::new();
    loop {
        match rest.next()? {
            '"' => return Some(argument),
            '\\' => {
                // The string's escaping leaves one backslash of these two, which escapes what follows it.
                let escaped = (rest.next()? == '\\').then(|| rest.next())??;
                argument.push(if escaped == '\\' { rest.next().filter(|c| *c == '\\')? } else { escaped });
            }
            '%' => argument.push(rest.next().filter(|c| *c == '%')?),
            c => argument.push(c),
        }
    }
}
