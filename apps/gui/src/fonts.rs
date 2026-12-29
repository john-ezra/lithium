//! The app's faces. Prose and chrome are set in one the app carries, so that every machine draws the same look: its
//! files are in `fonts/` beside the app's sources, are part of the program, and are given to GPUI as the app starts.
//! Code, keys, diffs and terminals are set in the system's own monospace face. Nothing is fetched, and nothing is
//! installed among the system's faces.

use gpui::{App, SharedString};
use std::borrow::Cow;

// GPUI on Linux loads variable fonts only at their regular weight. Each weight and slant gets its own file.
const CARRIED: &str = if cfg!(the_future) { "The Future" } else { "Inter" };
const FILES: &[&[u8]] = include!(concat!(env!("OUT_DIR"), "/fonts.rs"));

pub struct Faces {
    pub sans: SharedString,
    pub mono: SharedString,
}

/// Gives GPUI the face the app carries, and names it with the system's monospace one. Where GPUI could not take the
/// files, it draws the name in whatever face the system has.
pub fn start(cx: &App) -> Faces {
    _ = cx.text_system().add_fonts(FILES.iter().copied().map(Cow::Borrowed).collect());
    Faces { sans: CARRIED.into(), mono: monospace() }
}

/// GPUI matches a family by its exact name, so the face a desktop names by its kind is resolved to a name once, as the
/// app starts. On Linux, as fontconfig resolves it for every program that asks for a monospace face, which is where the
/// user sets it. Where it cannot be asked, GPUI's own stand-in, which it falls back from to whatever the system has.
#[cfg(target_os = "linux")]
fn monospace() -> SharedString {
    let matched = || {
        let found =
            std::process::Command::new("fc-match").args(["--format=%{family[0]}", "monospace"]).output().ok()?;
        let name = String::from_utf8(found.stdout).ok()?;
        (found.status.success() && !name.is_empty()).then(|| SharedString::from(name))
    };
    matched().unwrap_or_else(|| ".ZedMono".into())
}

/// Menlo has come with every macOS since 10.6.
#[cfg(not(target_os = "linux"))]
fn monospace() -> SharedString {
    "Menlo".into()
}
