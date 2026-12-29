//! A pairing link as a QR code, for a phone's camera to read off a terminal.

use qrcode::{EcLevel, QrCode, render::unicode::Dense1x2};

/// Black on white whatever the terminal's theme, as a camera needs: these two of its 256 colors no theme changes. Two
/// rows of the code go to a line, each line ending with a newline.
pub fn drawn(link: &str) -> Option<String> {
    // The least correction makes the smallest code, and nothing covers or dirties one on a screen.
    let code = QrCode::with_error_correction_level(link, EcLevel::L).ok()?;
    // The characters draw the dark squares.
    let drawn = code.render::<Dense1x2>().build();
    Some(drawn.lines().map(|line| format!("\x1b[38;5;16;48;5;231m{line}\x1b[0m\n")).collect())
}
