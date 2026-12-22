//! The desktop app's place in the desktop's app launcher: a desktop entry in the user's own applications folder, which
//! starts the app by the path it was listed under. `lithium-gui launcher install` writes it, and whatever removes the
//! app removes it, each reading the same file here.

use std::io;
use std::path::{Path, PathBuf};

/// Named as the window names itself, so that the desktop matches its windows to the entry.
const ENTRY: &str = "lithium-gui.desktop";

pub struct LauncherEntry {
    file: PathBuf,
}

impl LauncherEntry {
    /// Where the XDG base directories put the user's own entries. `None` where the desktop lists no app by an entry,
    /// or the user's home is not known.
    pub fn of_this_user() -> Option<Self> {
        if cfg!(any(target_os = "macos", windows)) {
            return None;
        }
        let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|data| data.is_absolute());
        let data = data.or_else(|| Some(lithium_protocol::home()?.join(".local/share")))?;
        Some(Self { file: data.join("applications").join(ENTRY) })
    }

    pub fn file(&self) -> &Path {
        &self.file
    }

    /// The repository has no icon yet, so the entry names none.
    pub fn write(&self, program: &Path) -> Result<(), String> {
        let named = program.to_str().filter(|path| !path.chars().any(char::is_control)).ok_or_else(|| {
            format!("{} cannot be written in a desktop entry: name it by a path of plain text", program.display())
        })?;
        let text = format!(
            "[Desktop Entry]\nType=Application\nName=Lithium\nComment=Run coding agents across your machines\n\
             Exec={}\nTerminal=false\nCategories=Development;\nStartupWMClass=lithium-gui\n",
            quoted(named)
        );
        let folder = self.file.parent().ok_or("the entry is in no folder")?;
        std::fs::create_dir_all(folder).map_err(|error| format!("cannot make {}: {error}", folder.display()))?;
        let incoming = folder.join(format!(".{ENTRY}.{}", std::process::id()));
        std::fs::write(&incoming, text).and_then(|()| std::fs::rename(&incoming, &self.file)).map_err(|error| {
            let _ = std::fs::remove_file(&incoming);
            format!("cannot write {}: {error}", self.file.display())
        })
    }

    /// The program the entry starts. `None` where there is no entry, or it is not one [`Self::write`] wrote.
    pub fn program(&self) -> Option<PathBuf> {
        let text = std::fs::read_to_string(&self.file).ok()?;
        text.lines().find_map(|line| line.strip_prefix("Exec=")).and_then(unquoted).map(PathBuf::from)
    }

    pub fn remove(&self) -> io::Result<()> {
        std::fs::remove_file(&self.file)
    }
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
