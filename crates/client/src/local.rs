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

/// What came of an installation setting itself up as its app opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetUp {
    /// It is set up, or is another owner's to set up.
    Done,
    /// Another owner holds Lithium here, and moving it into the app would end the work this names, so nothing was
    /// changed: the person is asked [`TAKE_OVER`] first, with what would end as the warning.
    Asks(String),
    /// It could not be, for the reason given in words for the user. The app still opens.
    Failed(String),
}

/// What the Mac app asks before it moves into itself an installation whose daemon has work running.
pub const TAKE_OVER: &str = "Move Lithium into the app?";

/// What going on with it does, under the question.
pub const TAKE_OVER_SAYS: &str = "Another installation holds Lithium on this Mac. The app takes its place and restarts \
                                  the daemon from inside itself. Your threads and settings are kept.";

/// Its choices, the safe one first, which leaves the app working with the installation as it is until it next opens.
pub const TAKE_OVER_CHOICES: [&str; 2] = ["Not now", "Move"];

/// Has an installation that sets itself up as its app opens do so: see [`lithium_update::Installer::set_up`]. Done
/// before the app looks for its daemon, which is then the one its login service started, and never while it holds a
/// link to one, since a move stops the daemon of the installation it takes over. `agreed` once the person has
/// answered [`TAKE_OVER`] with going on.
pub fn set_up_installation(agreed: bool) -> SetUp {
    let installer = std::env::current_exe().and_then(canonical).ok().and_then(|p| lithium_update::Installer::at(&p));
    match installer.map(|installer| installer.set_up(agreed)) {
        None | Some(Ok(None)) => SetUp::Done,
        Some(Ok(Some(ends))) => SetUp::Asks(ending(&ends)),
        Some(Err(error)) => {
            let error = error.strip_prefix("lithium install: ").unwrap_or(&error);
            SetUp::Failed(format!("Could not set Lithium up: {error}."))
        }
    }
}

/// What a move would end, as an update that restarts the daemon says it: from the first line, which says what, and
/// the lines after it, each a thread's name.
fn ending(ends: &str) -> String {
    let mut lines = ends.lines().map(str::trim).filter(|line| !line.is_empty());
    let what = lines.next().unwrap_or_default().to_owned();
    let threads: Vec<_> = lines.collect();
    match threads.is_empty() {
        true => what,
        false => format!("{what} Affected threads include “{}”.", threads.join("”, “")),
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
