//! The client library as the iPhone app's Swift reaches it. UniFFI writes the Swift side from what is exported here, so
//! the app draws and takes input and the library knows everything else, as every app's does. What crosses is plain
//! data: the library's own types where they are plain already, named to UniFFI as they are, and nothing worked out
//! here that the library could work out for every app.

use lithium_client::palette::{Hues, Mode, Palette, Rgb};
use lithium_client::panel::{Rgba, Tones};

uniffi::setup_scaffolding!();

/// The client library's version, which is the app's own: a release builds the library for each package it ships in.
#[uniffi::export]
pub fn version() -> String {
    lithium_client::VERSION.to_owned()
}

/// Lithium's own palette in light or dark, and the Panel look's tones stepped from it. A phone follows the system's
/// appearance, and has no theme to choose from.
#[uniffi::export]
pub fn look(mode: Mode) -> Look {
    let palette = Palette::own(mode);
    Look { tones: Tones::of(&palette), palette }
}

#[derive(uniffi::Record)]
pub struct Look {
    pub palette: Palette,
    pub tones: Tones,
}

#[uniffi::remote(Enum)]
pub enum Mode {
    Dark,
    Light,
}

#[uniffi::remote(Record)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

#[uniffi::remote(Record)]
pub struct Rgba {
    pub color: Rgb,
    pub alpha: f32,
}

#[uniffi::remote(Record)]
pub struct Palette {
    pub mode: Mode,
    pub background: Rgb,
    pub surface: Rgb,
    pub foreground: Rgb,
    pub muted: Rgb,
    pub accent: Rgb,
    pub fill: Rgb,
    pub on_fill: Rgb,
    pub border: Rgb,
    pub selection: Rgb,
    pub highlight: Rgb,
    pub raised: Rgb,
    pub track: Rgb,
    pub thumb: Rgb,
    pub success: Rgb,
    pub warning: Rgb,
    pub error: Rgb,
    pub hues: Hues,
}

#[uniffi::remote(Record)]
pub struct Hues {
    pub muted: Rgb,
    pub red: Rgb,
    pub green: Rgb,
    pub yellow: Rgb,
    pub blue: Rgb,
    pub magenta: Rgb,
    pub cyan: Rgb,
}

#[uniffi::remote(Record)]
pub struct Tones {
    pub base: Rgba,
    pub pane: Rgba,
    pub well: Rgba,
    pub field: Rgba,
    pub message_box: Rgba,
    pub float: Rgba,
    pub line: Rgba,
    pub edge: Rgba,
    pub hover: Rgba,
    pub chosen: Rgba,
    pub meter_track: Rgba,
    pub keyed: Rgba,
    pub glow: Rgba,
    pub rest: Rgba,
    pub note: Rgba,
    pub added: Rgba,
    pub removed: Rgba,
    pub added_within: Rgba,
    pub removed_within: Rgba,
    pub found: Rgba,
    pub scrim: Rgba,
    pub wide_shadow: Rgba,
    pub close_shadow: Rgba,
}
