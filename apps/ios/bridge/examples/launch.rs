//! Prints what the app's launch screen is drawn in, for light and then for dark, a line each: the mode, the window's
//! ground and the mark's ink on it, in hex. iOS draws that screen before the app runs, so it cannot ask the library as
//! the app does, and `bin/ios-bridge` writes these into what it draws from.

use lithium_client::palette::{Mode, Palette, Rgb};
use lithium_client::panel::Tones;

fn main() {
    let hex = |Rgb { r, g, b }| format!("{r:02x}{g:02x}{b:02x}");
    for (name, mode) in [("light", Mode::Light), ("dark", Mode::Dark)] {
        let palette = Palette::own(mode);
        println!("{name} {} {}", hex(Tones::of(&palette).base.color), hex(palette.foreground));
    }
}
