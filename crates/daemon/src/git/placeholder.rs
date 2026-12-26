//! A Mac without Apple's command line developer tools has no Git, and has `/usr/bin/git` all the same: a placeholder
//! that, run, only has macOS offer the tools in a window, and fails. The daemon asks Git about folders unasked, as the
//! one an interface was opened in, so it looks before it runs one, and leaves macOS to make its offer where Git is
//! needed.

use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

const PLACEHOLDER: &str = "/usr/bin/git";

/// Asked for the tools' folder, it fails where there are none, and offers nothing.
const SELECTS_TOOLS: &str = "/usr/bin/xcode-select";

/// What to do comes first, as a line with room for only the start of this still says it.
pub(super) const NOT_INSTALLED: &str = "git is not installed: run `xcode-select --install` to get it with Apple's \
                                        command line developer tools";

/// Whether the `git` first on `path` is the placeholder with no tools behind it. Asked before each `git`, so the tools
/// serve from the moment they are installed.
pub(super) fn stands_alone(path: Option<&OsStr>) -> bool {
    /// Tools once found are not looked for again.
    static TOOLS_FOUND: AtomicBool = AtomicBool::new(false);
    if !cfg!(target_os = "macos") {
        return false;
    }
    let first = path
        .and_then(|path| std::env::split_paths(path).find_map(|folder| lithium_protocol::program_in(&folder, "git")));
    if first.as_deref() != Some(Path::new(PLACEHOLDER)) || TOOLS_FOUND.load(Ordering::Relaxed) {
        return false;
    }
    let mut asked = Command::new(SELECTS_TOOLS);
    asked.arg("--print-path").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // Only its own refusal says there are none: where it cannot be asked, `git` runs as it always has.
    let none = asked.status().is_ok_and(|said| !said.success());
    TOOLS_FOUND.store(!none, Ordering::Relaxed);
    none
}

/// Has macOS offer the tools, by running the placeholder as any other program would have. Once for a daemon's run, as
/// the offer is a window on the machine's own screen, and declining it is an answer.
pub(super) fn offer() {
    static OFFERED: AtomicBool = AtomicBool::new(false);
    if OFFERED.swap(true, Ordering::Relaxed) {
        return;
    }
    let mut placeholder = Command::new(PLACEHOLDER);
    placeholder.arg("--version").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Ok(mut offering) = placeholder.spawn() {
        // Waited for apart, since nothing promises that it ends before the window is answered.
        std::thread::spawn(move || offering.wait());
    }
}
