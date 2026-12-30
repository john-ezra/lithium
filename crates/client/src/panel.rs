//! The tones of the Panel look, the look every app with a window of its own draws in: stepped from the palette in force,
//! so that they follow light and dark and a theme as the palette does. Each app turns them into its toolkit's colors and
//! keeps its own sizes, since a desktop is pointed at and a phone is touched.
//!
//! The look is opaque, dense and quiet. The window is one base tone, which columns stand on with no fill and no line;
//! each pane is a panel set into it. Things are told apart by a hairline or a step of tone, and only what floats over
//! the window casts a shadow.

use crate::palette::{Mode, Palette, Rgb};

/// A color laid over what is under it, `alpha` of the way from that to the color.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba {
    pub color: Rgb,
    pub alpha: f32,
}

impl From<Rgb> for Rgba {
    fn from(color: Rgb) -> Self {
        Self { color, alpha: 1. }
    }
}

/// The tones the look steps from a palette, in an app's own colors once [`Tones::map`] has turned them. None is a new
/// hue: each is the background, the text or the accent, mixed into another or thinned. One that is thinned shows what
/// is under it, and so reads on any ground.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tones<C = Rgba> {
    /// The window, which the columns stand on.
    pub base: C,
    /// A pane's panel.
    pub pane: C,
    /// What is sunk into a pane: a piece of code, a terminal's screen.
    pub well: C,
    /// Where typing goes, and what the user wrote.
    pub field: C,
    /// The message box.
    pub message_box: C,
    /// What floats over the window.
    pub float: C,
    /// A hairline.
    pub line: C,
    /// A hairline that has to be seen: the edge of a chip, and of what floats.
    pub edge: C,
    /// A row under the pointer, and the ground of a key's chip.
    pub hover: C,
    /// The row that is open or in force, as against the one the keys are on, which is the palette's highlight. The
    /// ground of code in a line of text.
    pub chosen: C,
    /// A meter's track, under the part of it that is used.
    pub meter_track: C,
    /// The edge of what has the keys.
    pub keyed: C,
    /// The glow outside that edge, around what is typed into, and around a picture the keys are on.
    pub glow: C,
    /// A row's words at rest, a step back from the foreground that the chosen row is drawn in.
    pub rest: C,
    /// A note: what is said beside a title, what a key does. A step back from the palette's muted, which labels are in.
    pub note: C,
    /// Under a line of a diff that was added, and under one that was removed.
    pub added: C,
    pub removed: C,
    /// Under what changed within such a line, a step stronger, over the line's own tone.
    pub added_within: C,
    pub removed_within: C,
    /// Under what Find found, where it reads. The match stepped to is on the palette's warning itself.
    pub found: C,
    /// Over the window, under what floats.
    pub scrim: C,
    /// The shadow of what floats: a wide one, and a close one under it.
    pub wide_shadow: C,
    pub close_shadow: C,
}

impl Tones {
    /// Light takes the darker of the two grounds for the window, so that a pane is the lighter one in both.
    pub fn of(palette: &Palette) -> Self {
        let (ground, ink) = (palette.background, palette.foreground);
        let into = |from: Rgb, by: f32| Rgba::from(ground.mixed(from, by));
        let thin = |color: Rgb, alpha: f32| Rgba { color, alpha };
        let black = Rgb::hex(0x000000);
        match palette.mode {
            Mode::Dark => Self {
                base: ground.into(),
                pane: into(ink, 0.035),
                well: ground.into(),
                field: into(ink, 0.065),
                message_box: into(ink, 0.065),
                float: into(ink, 0.07),
                line: thin(ink, 0.09),
                edge: thin(ink, 0.16),
                hover: thin(ink, 0.05),
                chosen: thin(ink, 0.09),
                meter_track: thin(ink, 0.09),
                keyed: thin(palette.accent, 0.62),
                glow: thin(palette.accent, 0.13),
                rest: into(ink, 0.88),
                note: into(palette.muted, 0.68),
                added: thin(palette.success, 0.11),
                removed: thin(palette.error, 0.11),
                added_within: thin(palette.success, 0.2),
                removed_within: thin(palette.error, 0.22),
                found: thin(palette.warning, 0.3),
                scrim: thin(ground, 0.58),
                wide_shadow: thin(black, 0.6),
                close_shadow: thin(black, 0.45),
            },
            Mode::Light => Self {
                base: into(ink, 0.06),
                pane: ground.into(),
                well: into(ink, 0.035),
                field: into(ink, 0.035),
                message_box: ground.into(),
                float: ground.into(),
                line: thin(ink, 0.12),
                edge: thin(ink, 0.2),
                hover: thin(ink, 0.05),
                chosen: thin(ink, 0.09),
                meter_track: thin(ink, 0.13),
                keyed: thin(palette.accent, 0.72),
                glow: thin(palette.accent, 0.08),
                rest: into(ink, 0.9),
                note: into(palette.muted, 0.76),
                added: thin(palette.success, 0.13),
                removed: thin(palette.error, 0.11),
                added_within: thin(palette.success, 0.2),
                removed_within: thin(palette.error, 0.16),
                found: thin(palette.warning, 0.3),
                scrim: thin(ink, 0.22),
                wide_shadow: thin(ink, 0.22),
                close_shadow: thin(ink, 0.12),
            },
        }
    }
}

impl<C> Tones<C> {
    /// Each tone turned into another kind of color: an app's own, from the library's.
    pub fn map<D>(self, color: impl Fn(C) -> D) -> Tones<D> {
        Tones {
            base: color(self.base),
            pane: color(self.pane),
            well: color(self.well),
            field: color(self.field),
            message_box: color(self.message_box),
            float: color(self.float),
            line: color(self.line),
            edge: color(self.edge),
            hover: color(self.hover),
            chosen: color(self.chosen),
            meter_track: color(self.meter_track),
            keyed: color(self.keyed),
            glow: color(self.glow),
            rest: color(self.rest),
            note: color(self.note),
            added: color(self.added),
            removed: color(self.removed),
            added_within: color(self.added_within),
            removed_within: color(self.removed_within),
            found: color(self.found),
            scrim: color(self.scrim),
            wide_shadow: color(self.wide_shadow),
            close_shadow: color(self.close_shadow),
        }
    }
}
