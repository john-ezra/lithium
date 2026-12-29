//! What finds this machine's daemon and the user's own places, and what every Lithium program does as it starts. The
//! daemon must agree on each, which is why they come from the crates it shares with the daemon.

pub use lithium_local::local_socket_path;
pub use lithium_protocol::{
    Home, LoginService, RESTART_PENDING, canonical, edit_interface, home, log_panics_by_place_only, private_folder,
    program_named, refuse_unread_settings, share_or_device, started_as,
};
pub use lithium_update::{Installer, LauncherEntry, hold_set};

/// Finish an upgrade as an installed app opens. Removing unused versions can take a moment, so the window need
/// not wait for it. An app cannot know that no older daemon runs.
pub fn maintain_installation() {
    std::thread::spawn(|| {
        if let Ok(program) = std::env::current_exe().and_then(canonical)
            && let Some(installer) = lithium_update::Installer::at(&program)
        {
            if program.ends_with(LauncherEntry::APP_ID)
                && let Some(entry) = LauncherEntry::of_this_user()
                && let Err(error) = entry.add_icon(&program)
            {
                eprintln!("Could not add Lithium's launcher icon: {error}");
            }
            installer.remove_unused(false);
        }
    });
}

/// Whether this program is in the Mac app and the app is where it cannot stay, so that nothing it would set up from
/// its own place would last: see [`lithium_update::Installer::misplaced`].
pub fn misplaced() -> bool {
    let installer = std::env::current_exe().and_then(canonical).ok().and_then(|p| lithium_update::Installer::at(&p));
    installer.is_some_and(|installer| installer.misplaced())
}

/// Has an installation that sets itself up as its app opens do so: see [`lithium_update::Installer::set_up`]. Done
/// before the app looks for its daemon, which is then the one its login service started. An app that cannot be set
/// up still opens.
pub fn set_up_installation() {
    let installer = std::env::current_exe().and_then(canonical).ok().and_then(|p| lithium_update::Installer::at(&p));
    if let Some(Err(error)) = installer.map(|installer| installer.set_up()) {
        eprintln!("Could not set Lithium up: {error}");
    }
}

/// A folder as an app names it to the user: from `~` where it is in their home.
pub fn folder_as_shown(folder: &str, home: Option<&str>) -> String {
    // A home of only slashes is the root, from which folders show as they are rather than from a `~`.
    let home = home.map(|home| home.trim_end_matches('/')).filter(|home| !home.is_empty());
    match home.and_then(|home| folder.strip_prefix(home)) {
        Some("") => "~".to_owned(),
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => folder.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::folder_as_shown;

    #[test]
    fn a_folder_in_the_home_directory_shows_from_a_tilde_and_any_other_as_it_is() {
        let home = Some("/home/someone");

        assert_eq!(folder_as_shown("/home/someone/project", home), "~/project");
        assert_eq!(folder_as_shown("/home/someone", home), "~");
        assert_eq!(folder_as_shown("/home/someone-else/project", home), "/home/someone-else/project");
        assert_eq!(folder_as_shown("/srv/project", home), "/srv/project");
        assert_eq!(folder_as_shown("/srv/project", Some("/")), "/srv/project");
        assert_eq!(folder_as_shown("/srv/project", None), "/srv/project");
        assert_eq!(folder_as_shown("/home/someone/project", Some("/home/someone/")), "~/project");
        assert_eq!(folder_as_shown("/home/someone", Some("/home/someone//")), "~");
    }
}
