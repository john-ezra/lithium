//! A pairing link as a QR code, for a phone's camera to read off a screen.

use qrcode::{Color, EcLevel, QrCode};
use std::fmt;

/// The light border a camera needs around a code, in squares.
const QUIET: usize = 4;

/// A link's QR code: its squares in rows from the top, with the light border a camera needs around them. Whoever reads
/// it has the link, so where the link is a secret it is one too.
#[derive(Clone, PartialEq, Eq)]
pub struct Qr {
    side: usize,
    dark: Vec<bool>,
}

impl Qr {
    /// `None` where the link is longer than a code holds.
    pub fn of(link: &str) -> Option<Self> {
        // The least correction makes the smallest code, and nothing covers or dirties one on a screen.
        let code = QrCode::with_error_correction_level(link, EcLevel::L).ok()?;
        let inner = code.width();
        let side = inner + 2 * QUIET;
        let mut dark = vec![false; side * side];
        for (at, color) in code.into_colors().into_iter().enumerate() {
            dark[(at / inner + QUIET) * side + at % inner + QUIET] = color == Color::Dark;
        }
        Some(Self { side, dark })
    }

    /// How many squares a row holds, which is also how many rows there are.
    pub fn side(&self) -> usize {
        self.side
    }

    /// Each row from the top, `true` where a square is dark.
    pub fn rows(&self) -> impl Iterator<Item = &[bool]> {
        self.dark.chunks(self.side)
    }

    /// Two rows to a line of text, for a terminal, whose characters are twice as tall as they are wide. A line is
    /// stretches of one ground each, whose ink is the other color. The ground is the lower row's color, and the upper
    /// row, where it differs, is an upper half block in the ink. Two rows alike are so drawn by the ground alone, since
    /// a terminal that takes a full block from its font leaves seams between lines that a camera cannot read through.
    pub fn lines(&self) -> Vec<Vec<Stretch>> {
        let line = |rows: &[bool]| {
            let (upper, lower) = rows.split_at(self.side);
            let mut stretches: Vec<Stretch> = Vec::new();
            for (at, upper) in upper.iter().enumerate() {
                let dark = lower.get(at).copied().unwrap_or(false);
                if stretches.last().is_none_or(|last| last.dark != dark) {
                    stretches.push(Stretch { dark, text: String::new() });
                }
                let stretch = stretches.last_mut().expect("one was just made");
                stretch.text.push(if *upper == dark { ' ' } else { '▀' });
            }
            stretches
        };
        self.dark.chunks(2 * self.side).map(line).collect()
    }
}

/// Part of a line of [`Qr::lines`]: its characters, and whether its ground is the dark color, with the light as its
/// ink, or the other way about.
pub struct Stretch {
    pub dark: bool,
    pub text: String,
}

/// Without its squares, which tell the link.
impl fmt::Debug for Qr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Qr({})", self.side)
    }
}

/// For a terminal that prints what it is given: black and white whatever its theme, in the two of its 256 colors that
/// no theme changes, each line ending with a newline.
pub fn drawn(link: &str) -> Option<String> {
    let mut drawn = String::new();
    for line in Qr::of(link)?.lines() {
        for Stretch { dark, text } in line {
            let (ink, ground) = if dark { (231, 16) } else { (16, 231) };
            drawn += &format!("\x1b[38;5;{ink};48;5;{ground}m{text}");
        }
        drawn += "\x1b[0m\n";
    }
    Some(drawn)
}
