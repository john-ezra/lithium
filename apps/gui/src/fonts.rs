//! The system's own faces: a proportional one for prose and chrome, and a monospace one for code, keys, diffs and
//! terminals. Nothing is fetched or bundled. GPUI matches a family by its exact name, so the faces a desktop names by
//! their kind, `sans-serif` and `monospace`, are resolved to names once, as the app starts.

use gpui::SharedString;

pub struct Faces {
    pub sans: SharedString,
    pub mono: SharedString,
}

/// On Linux, as fontconfig resolves them for every program that asks for a kind of face, which is where the user sets
/// them. Where it cannot be asked, GPUI's own stand-ins, which it falls back from to whatever faces the system has.
#[cfg(target_os = "linux")]
pub fn system() -> Faces {
    let matched = |kind: &str| {
        let found = std::process::Command::new("fc-match").args(["--format=%{family[0]}", kind]).output().ok()?;
        let name = String::from_utf8(found.stdout).ok()?;
        (found.status.success() && !name.is_empty()).then(|| SharedString::from(name))
    };
    Faces {
        sans: matched("sans-serif").unwrap_or_else(|| ".SystemUIFont".into()),
        mono: matched("monospace").unwrap_or_else(|| ".ZedMono".into()),
    }
}

/// GPUI resolves the system's interface face itself, and Menlo has come with every macOS since 10.6.
#[cfg(not(target_os = "linux"))]
pub fn system() -> Faces {
    Faces { sans: ".SystemUIFont".into(), mono: "Menlo".into() }
}
