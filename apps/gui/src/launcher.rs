//! `lithium-gui launcher install` lists the app in the desktop's app launcher, with a desktop entry in the user's own
//! applications folder that starts this program as it was started, links kept, as `lithiumd service install` names the
//! daemon to the service. So an app started through the install script's link, or the folder mise keeps for its newest
//! version, is started through it by the launcher too, and an upgrade moves what the entry starts without rewriting it.

use lithium_client::local::{home, started_as};
use std::path::{Path, PathBuf};

pub const HELP: &str = "\
Usage: lithium-gui launcher install

Lists the app in your desktop's app launcher. The launcher starts this program by the path you ran it by.";

/// Named as the window names itself, so that the desktop matches its windows to the entry.
const ENTRY: &str = "lithium-gui.desktop";

/// Writes the entry and says where.
pub fn install() -> Result<String, String> {
    if cfg!(any(target_os = "macos", windows)) {
        return Err("only a Linux desktop lists the app by an entry".to_owned());
    }
    let program = started_as().map_err(|error| format!("cannot find this program: {error}"))?;
    let folder = applications().ok_or("HOME is not set, so your applications folder is not known")?;
    let entry = folder.join(ENTRY);
    std::fs::create_dir_all(&folder).map_err(|error| format!("cannot make {}: {error}", folder.display()))?;
    let incoming = folder.join(format!(".{ENTRY}.{}", std::process::id()));
    let written = std::fs::write(&incoming, desktop_entry(&program)?).and_then(|()| std::fs::rename(&incoming, &entry));
    if let Err(error) = written {
        let _ = std::fs::remove_file(&incoming);
        return Err(format!("cannot write {}: {error}", entry.display()));
    }
    Ok(format!("Lithium is in your app launcher, which starts {}. Its entry: {}", program.display(), entry.display()))
}

/// Where the XDG base directories put the user's own entries.
fn applications() -> Option<PathBuf> {
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|data| data.is_absolute());
    Some(data.or_else(|| Some(home()?.join(".local/share")))?.join("applications"))
}

/// The repository has no icon yet, so the entry names none.
fn desktop_entry(program: &Path) -> Result<String, String> {
    let program = program.to_str().filter(|path| !path.chars().any(char::is_control)).ok_or_else(|| {
        format!("{} cannot be written in a desktop entry: name it by a path of plain text", program.display())
    })?;
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName=Lithium\nComment=Run coding agents across your machines\n\
         Exec={}\nTerminal=false\nCategories=Development;\nStartupWMClass=lithium-gui\n",
        quoted(program)
    ))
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
