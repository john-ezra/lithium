//! What a thread's links address: a file on the thread's machine, spelled one way however the reply wrote it, or a page
//! on the web.

use std::path::{Component, Path, PathBuf};

/// One spelling for each file a thread names, whichever way the reply wrote it: absolute where it is from the thread's
/// folder, with `.` and `..` taken away, and as written under `~/`, which only the daemon's machine reads. So spelled
/// it names one file on the thread's machine, whichever thread there is asked for it.
pub fn file(folder: &str, path: &str) -> String {
    if path == "~" || path.starts_with("~/") {
        return path.to_owned();
    }
    let mut named = PathBuf::new();
    for component in Path::new(folder).join(path).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                named.pop();
            }
            other => named.push(other),
        }
    }
    let named = named.to_string_lossy();
    // A thread on a Unix machine names its files with `/`, whichever system shows them.
    if folder.starts_with('/') { named.replace(std::path::MAIN_SEPARATOR, "/") } else { named.into_owned() }
}

/// Whether it is an `http` or `https` address, which the desktop's browser opens.
pub fn is_web(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}
