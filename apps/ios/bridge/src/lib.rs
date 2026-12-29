//! The client library as the iPhone app's Swift reaches it. UniFFI writes the Swift side from what is exported here, so
//! the app draws and takes input and the library knows everything else, as every app's does. What crosses is plain
//! data: the library's own types where they are plain already, named to UniFFI as they are, and nothing worked out
//! here that the library could work out for every app.

use lithium_client::palette::{Hues, Mode, Palette, Rgb, Tone};
use lithium_client::panel::{Rgba, Tones};
use lithium_client::phone::{self, said};
use lithium_client::standing::{FADE, FAINT, TURN};

mod session;

uniffi::setup_scaffolding!();

/// Pairs with the machine that made `link`, as this phone, named `name`: what the phone keeps of the pairing, which it
/// holds as a secret and gives [`session::Session::new`]. Waits for the machine, so the app calls it away from the
/// thread it draws on.
#[uniffi::export]
pub fn pair(link: String, name: String) -> Result<String, Refused> {
    phone::pair(&link, &name).map(|paired| paired.kept()).map_err(|reason| Refused::Refused { reason })
}

/// Has the machine of the pairing the phone kept, as [`pair`] gave it, remove this phone, once the app has let go of the
/// session through it: what to say, once, where the machine could not be told. Waits a few seconds for the machine at
/// most, so the app calls it away from the thread it draws on.
#[uniffi::export]
pub fn tell_forgotten(kept: String) -> Option<String> {
    let paired = phone::PairedDaemon::from_kept(&kept).ok()?;
    (!phone::tell_forgotten(&paired)).then(|| said::untold(&paired.name))
}

/// Why the machine did not pair, in a sentence for the user.
#[derive(Debug, uniffi::Error)]
pub enum Refused {
    Refused { reason: String },
}

impl std::fmt::Display for Refused {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self::Refused { reason } = self;
        formatter.write_str(reason)
    }
}

impl std::error::Error for Refused {}

/// Every word the app says that names nothing of the machine it is paired with.
#[uniffi::export]
pub fn words() -> Words {
    Words {
        pair: said::PAIR.to_owned(),
        pair_how: said::PAIR_HOW.to_owned(),
        pair_command: said::PAIR_COMMAND.to_owned(),
        pairing: said::PAIRING.to_owned(),
        not_kept: said::NOT_KEPT.to_owned(),
        menu: said::MENU.to_owned(),
        forget: said::FORGET.to_owned(),
        forget_confirm: said::FORGET_CONFIRM.to_owned(),
        cancel: said::CANCEL.to_owned(),
        ok: said::OK.to_owned(),
        replace_asked: said::REPLACE_ASKED.to_owned(),
        replace_confirm: said::REPLACE_CONFIRM.to_owned(),
        version: said::version(lithium_client::VERSION),
    }
}

#[derive(uniffi::Record)]
pub struct Words {
    pub pair: String,
    pub pair_how: String,
    pub pair_command: String,
    pub pairing: String,
    pub not_kept: String,
    pub menu: String,
    pub forget: String,
    pub forget_confirm: String,
    pub cancel: String,
    pub ok: String,
    pub replace_asked: String,
    pub replace_confirm: String,
    pub version: String,
}

/// A color the library tells something in, in light and in dark, so that what is drawn follows the system's appearance
/// without asking again.
#[derive(uniffi::Record)]
pub struct Ink {
    pub light: Rgb,
    pub dark: Rgb,
}

pub(crate) fn ink(tone: Tone) -> Ink {
    Ink { light: Palette::own(Mode::Light).tone(tone), dark: Palette::own(Mode::Dark).tone(tone) }
}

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
    let marks = Marks { turn: TURN.as_secs_f64(), fade: FADE.as_secs_f64(), faint: FAINT };
    Look { tones: Tones::of(&palette), palette, marks }
}

#[derive(uniffi::Record)]
pub struct Look {
    pub palette: Palette,
    pub tones: Tones,
    pub marks: Marks,
}

/// How the marks that move are moved: in seconds, a turn of the working mark's arc, and how long the waiting mark
/// takes to fade to `faint` and as long to come back.
#[derive(uniffi::Record)]
pub struct Marks {
    pub turn: f64,
    pub fade: f64,
    pub faint: f32,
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
