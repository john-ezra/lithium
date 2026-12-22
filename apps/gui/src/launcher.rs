//! `lithium-gui launcher install` lists the app in the desktop's app launcher, with a desktop entry in the user's own
//! applications folder that starts this program as it was started, links kept, as `lithiumd service install` names the
//! daemon to the service. So an app started through the install script's link, or the folder mise keeps for its newest
//! version, is started through it by the launcher too, and an upgrade moves what the entry starts without rewriting it.
//! `launcher uninstall` takes the entry away again, where it still starts this program.

use lithium_client::local::{LauncherEntry, canonical, started_as};

pub const HELP: &str = "\
Usage: lithium-gui launcher (install | uninstall)

install lists the app in your desktop's app launcher. The launcher starts this program by the path you ran it by.
uninstall removes that entry, and leaves one that starts another copy of the app.";

/// Writes the entry and says where.
pub fn install() -> Result<String, String> {
    let entry = entry()?;
    let program = started_as().map_err(|error| format!("cannot find this program: {error}"))?;
    entry.write(&program)?;
    let entry = entry.file().display();
    Ok(format!("Lithium is in your app launcher, which starts {}. Its entry: {entry}", program.display()))
}

/// Removes the entry only where it leads to this program, so that another copy's stays.
pub fn uninstall() -> Result<String, String> {
    let entry = entry()?;
    let Some(program) = entry.program() else {
        return Ok(format!(
            "Lithium has no entry of this app's in your app launcher. Looked for {}",
            entry.file().display()
        ));
    };
    let this =
        std::env::current_exe().and_then(canonical).map_err(|error| format!("cannot find this program: {error}"))?;
    if canonical(&program).ok() != Some(this) {
        let entry = entry.file().display();
        return Ok(format!("The entry {entry} starts {}, which is not this program, so it stays.", program.display()));
    }
    entry.remove().map_err(|error| format!("cannot remove {}: {error}", entry.file().display()))?;
    Ok(format!("Lithium is no longer in your app launcher. Removed {}", entry.file().display()))
}

fn entry() -> Result<LauncherEntry, String> {
    if cfg!(any(target_os = "macos", windows)) {
        return Err("only a Linux desktop lists the app by an entry".to_owned());
    }
    LauncherEntry::of_this_user().ok_or_else(|| "HOME is not set, so your applications folder is not known".to_owned())
}
