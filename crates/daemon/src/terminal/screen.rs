//! What a terminal shows, kept by the daemon so that a client that comes to it, or back to it, is shown it as it
//! stands: the grid of each of its two screens, the cursor, and the modes its programs set.
//!
//! The terminal is emulated by `vt100`, which keeps the grid, the cursor, and the modes of how keys and the mouse are
//! sent, and writes them out as a screen a fresh terminal draws the same. It leaves out two things a true screen
//! needs: the line-drawing characters a program asks for by switching to the DEC Special Graphics set, which it draws
//! as the letters that stand for them, and the modes of how keys are sent that came after it, the kitty keyboard's
//! flags, xterm's modified keys, and focus reporting. The characters are translated here before it sees them, and the
//! modes are kept beside it, from the sequences it hands on as its own unhandled.
//!
//! Only the screens are kept, never lines scrolled off them, so what is kept is bounded by the terminal's size.

use nullcode_protocol::TerminalSize;
use std::num::NonZeroU16;

/// The most columns and rows a terminal is given, whatever a client asks, which bounds what its screens keep.
pub(crate) const LARGEST: TerminalSize = TerminalSize { cols: 512, rows: 256 };

/// What a terminal shows.
pub(crate) struct Screen {
    parser: vt100::Parser<Modes>,
    charsets: Charsets,
}

impl Screen {
    pub(crate) fn new(size: TerminalSize) -> Self {
        let (rows, cols) = dimensions(size);
        Self {
            parser: vt100::Parser::new_with_callbacks(rows, cols, 0, Modes::default()),
            charsets: Charsets::default(),
        }
    }

    /// Takes in what the terminal's programs wrote.
    pub(crate) fn feed(&mut self, bytes: &[u8]) {
        let mut translated = Vec::with_capacity(bytes.len());
        for &byte in bytes {
            match self.charsets.next(byte) {
                Scanned::Byte(byte) => translated.push(byte),
                Scanned::Drawn(drawn) => translated.extend_from_slice(drawn.encode_utf8(&mut [0; 4]).as_bytes()),
                // A full reset resets what is kept beside the emulator once the emulator has reached it.
                Scanned::Reset => {
                    translated.push(byte);
                    self.parser.process(&translated);
                    translated.clear();
                    *self.parser.callbacks_mut() = Modes::default();
                }
            }
        }
        self.parser.process(&translated);
    }

    pub(crate) fn resize(&mut self, size: TerminalSize) {
        let (rows, cols) = dimensions(size);
        self.parser.set_size(rows, cols);
    }

    pub(crate) fn size(&self) -> TerminalSize {
        let (rows, cols) = self.parser.screen().size();
        TerminalSize { cols: cols.get(), rows: rows.get() }
    }

    /// What, written to a fresh terminal of this one's size, makes it show what this one shows, and take keys and
    /// draw what follows as this one does: the main screen, and over it the alternate screen if a program shows it;
    /// the cursor; and the modes.
    pub(crate) fn snapshot(&self) -> Vec<u8> {
        let screen = self.parser.screen();
        let modes = self.parser.callbacks();
        let mut snapshot = Vec::new();
        if screen.alternate_screen() {
            // The main screen is drawn first, as leaving the alternate screen shows it, and then the alternate screen
            // over it, which keeps where the main screen's cursor is to put it back there.
            let (rows, cols) = screen.size();
            let mut main = vt100::Parser::new(rows, cols, 0);
            *main.screen_mut() = screen.clone();
            main.process(b"\x1b[?1049l");
            snapshot.extend_from_slice(main.screen().contents_formatted().as_bytes());
            modes.kitty[0].write(&mut snapshot);
            snapshot.extend_from_slice(b"\x1b[?1049h");
        }
        snapshot.extend_from_slice(screen.state_formatted().as_bytes());
        modes.write(screen.alternate_screen(), &mut snapshot);
        self.charsets.write(&mut snapshot);
        snapshot
    }

    #[cfg(test)]
    pub(crate) fn contents(&self) -> String {
        self.parser.screen().contents()
    }
}

/// `size` as a terminal is given it: at least one column and row, and at most [`LARGEST`].
pub(crate) fn fitted(size: TerminalSize) -> TerminalSize {
    TerminalSize { cols: size.cols.clamp(1, LARGEST.cols), rows: size.rows.clamp(1, LARGEST.rows) }
}

/// `size`, [`fitted`], as the emulator takes it, rows first.
fn dimensions(size: TerminalSize) -> (NonZeroU16, NonZeroU16) {
    let TerminalSize { cols, rows } = fitted(size);
    (NonZeroU16::new(rows).expect("fitted"), NonZeroU16::new(cols).expect("fitted"))
}

/// The modes of how keys are sent that the emulator does not keep.
#[derive(Default)]
struct Modes {
    /// Whether the terminal is to say when it gains and loses the keyboard.
    focus: bool,
    /// xterm's level of modified keys, sent as sequences of their own: 0 for none.
    other_keys: u16,
    /// The kitty keyboard's flags of the main screen and of the alternate screen, which each keep their own.
    kitty: [Kitty; 2],
}

/// The kitty keyboard's flags for one screen: those in force, and those pushed beneath them.
#[derive(Default)]
struct Kitty {
    flags: u16,
    pushed: Vec<u16>,
}

/// The most flags kept pushed for a screen, beyond which the oldest go, as kitty bounds its own.
const KITTY_PUSHED: usize = 16;

impl Kitty {
    fn push(&mut self, flags: u16) {
        if self.pushed.len() == KITTY_PUSHED {
            self.pushed.remove(0);
        }
        self.pushed.push(std::mem::replace(&mut self.flags, flags));
    }

    fn pop(&mut self, count: u16) {
        for _ in 0..count.max(1) {
            self.flags = self.pushed.pop().unwrap_or(0);
        }
    }

    /// The sequences that give a fresh screen these flags, and these pushed beneath them.
    fn write(&self, out: &mut Vec<u8>) {
        let mut flags = self.pushed.iter().chain([&self.flags]);
        if let Some(first) = flags.next().filter(|_| self.flags != 0 || !self.pushed.is_empty()) {
            out.extend_from_slice(format!("\x1b[={first};1u").as_bytes());
            for pushed in flags {
                out.extend_from_slice(format!("\x1b[>{pushed}u").as_bytes());
            }
        }
    }
}

impl Modes {
    fn write(&self, alternate: bool, out: &mut Vec<u8>) {
        self.kitty[usize::from(alternate)].write(out);
        if self.other_keys != 0 {
            out.extend_from_slice(format!("\x1b[>4;{}m", self.other_keys).as_bytes());
        }
        if self.focus {
            out.extend_from_slice(b"\x1b[?1004h");
        }
    }
}

impl vt100::Callbacks for Modes {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        first: Option<u8>,
        _second: Option<u8>,
        params: &[&[u16]],
        last: char,
    ) {
        let param = |at: usize| params.get(at).and_then(|param| param.first().copied());
        let kitty = &mut self.kitty[usize::from(screen.alternate_screen())];
        match (first, last) {
            (Some(b'?'), 'h' | 'l') if params.iter().any(|param| **param == [1004]) => self.focus = last == 'h',
            (Some(b'>'), 'm') if param(0).is_none_or(|resource| resource == 4) => {
                self.other_keys = param(1).unwrap_or(0);
            }
            (Some(b'='), 'u') => {
                let flags = param(0).unwrap_or(0);
                kitty.flags = match param(1).unwrap_or(1) {
                    2 => kitty.flags | flags,
                    3 => kitty.flags & !flags,
                    _ => flags,
                };
            }
            (Some(b'>'), 'u') => kitty.push(param(0).unwrap_or(0)),
            (Some(b'<'), 'u') => kitty.pop(param(0).unwrap_or(1)),
            _ => {}
        }
    }
}

/// Which characters the terminal draws for the letters a program writes, as it chose with designations and shifts:
/// the main set, G0, or with a shift out, the second, G1, each ASCII or DEC Special Graphics. It reads the bytes as a
/// terminal does to find the letters that are text, outside every escape sequence.
#[derive(Default)]
struct Charsets {
    scan: Scan,
    graphics: [bool; 2],
    shifted: bool,
}

#[derive(Default, Clone, Copy)]
enum Scan {
    #[default]
    Text,
    /// After an escape, which ends at its first byte that is not an intermediate one.
    Escape,
    /// After an escape and the intermediate byte that names the set, G0 or G1, that the final byte designates.
    Designating(usize),
    /// After an escape and an intermediate byte of another sequence.
    Intermediate,
    /// A control sequence, which ends at its final byte.
    Control,
    /// A string, such as a window's title, which ends at a bell or a string terminator.
    String,
    /// An escape in a string, which ends the string if a backslash follows.
    StringEnding,
}

/// What a byte the charsets read stands for.
enum Scanned {
    /// The byte itself.
    Byte(u8),
    /// This character, which the byte draws in DEC Special Graphics.
    Drawn(char),
    /// The byte itself, which ends a full reset of the terminal.
    Reset,
}

impl Charsets {
    fn next(&mut self, byte: u8) -> Scanned {
        let (next, scanned) = match (self.scan, byte) {
            (Scan::Text, 0x1b) => (Scan::Escape, Scanned::Byte(byte)),
            (Scan::Text, 0x0e | 0x0f) => {
                self.shifted = byte == 0x0e;
                (Scan::Text, Scanned::Byte(byte))
            }
            (Scan::Text, 0x5f..=0x7e) if self.graphics[usize::from(self.shifted)] => {
                (Scan::Text, Scanned::Drawn(SPECIAL_GRAPHICS[usize::from(byte - 0x5f)]))
            }
            (Scan::Text, _) => (Scan::Text, Scanned::Byte(byte)),
            (Scan::Escape, b'(') => (Scan::Designating(0), Scanned::Byte(byte)),
            (Scan::Escape, b')') => (Scan::Designating(1), Scanned::Byte(byte)),
            (Scan::Escape, b'[') => (Scan::Control, Scanned::Byte(byte)),
            (Scan::Escape, b']' | b'P' | b'_' | b'^' | b'X') => (Scan::String, Scanned::Byte(byte)),
            (Scan::Escape, 0x20..=0x2f) => (Scan::Intermediate, Scanned::Byte(byte)),
            (Scan::Escape, b'c') => {
                *self = Self::default();
                (Scan::Text, Scanned::Reset)
            }
            (Scan::Escape, _) => (Scan::Text, Scanned::Byte(byte)),
            (Scan::Designating(set), _) => {
                self.graphics[set] = byte == b'0';
                (Scan::Text, Scanned::Byte(byte))
            }
            (Scan::Intermediate, 0x20..=0x2f) => (Scan::Intermediate, Scanned::Byte(byte)),
            (Scan::Intermediate, _) => (Scan::Text, Scanned::Byte(byte)),
            (Scan::Control, 0x40..=0x7e) => (Scan::Text, Scanned::Byte(byte)),
            (Scan::Control, _) => (Scan::Control, Scanned::Byte(byte)),
            (Scan::String, 0x07) => (Scan::Text, Scanned::Byte(byte)),
            (Scan::String, 0x1b) => (Scan::StringEnding, Scanned::Byte(byte)),
            (Scan::String, _) => (Scan::String, Scanned::Byte(byte)),
            (Scan::StringEnding, b'\\') => (Scan::Text, Scanned::Byte(byte)),
            (Scan::StringEnding, _) => (Scan::String, Scanned::Byte(byte)),
        };
        self.scan = next;
        scanned
    }

    /// The designations and the shift that give a fresh terminal these sets.
    fn write(&self, out: &mut Vec<u8>) {
        for (set, designate) in b"()".iter().copied().enumerate() {
            if self.graphics[set] {
                out.extend_from_slice(&[0x1b, designate, b'0']);
            }
        }
        if self.shifted {
            out.push(0x0e);
        }
    }
}

/// What DEC Special Graphics draws for each letter from `_` to `~`, as xterm and Ghostty draw it.
const SPECIAL_GRAPHICS: [char; 32] = [
    '\u{a0}', '◆', '▒', '␉', '␌', '␍', '␊', '°', '±', '␤', '␋', '┘', '┐', '┌', '└', '┼', '⎺', '⎻', '─', '⎼', '⎽', '├',
    '┤', '┴', '┬', '│', '≤', '≥', 'π', '≠', '£', '·',
];

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: TerminalSize = TerminalSize { cols: 30, rows: 6 };

    fn fed(bytes: &[u8]) -> Screen {
        let mut screen = Screen::new(SIZE);
        screen.feed(bytes);
        screen
    }

    /// A fresh screen that has taken `screen`'s snapshot.
    fn restored(screen: &Screen) -> Screen {
        fed(&screen.snapshot())
    }

    /// A full-screen program draws on the alternate screen, over the shell's: a screen restored from a snapshot shows
    /// what it drew, and once it ends, the shell's screen as it was, with its cursor where it was.
    #[test]
    fn a_snapshot_taken_while_a_program_fills_the_screen_shows_it_and_the_shells_screen_beneath() {
        let shell = b"$ ls\r\nnotes.txt\r\n$ vi notes.txt";
        let editor = b"\x1b[?1049h\x1b[H\x1b[2Jhello\r\n~\r\n~\x1b[6;1H-- INSERT --\x1b[1;6H";
        let screen = fed(&[&shell[..], editor].concat());

        let mut restored = restored(&screen);

        assert_eq!(restored.contents(), screen.contents());
        assert_eq!(restored.parser.screen().cursor_position(), (0, 5));
        restored.feed(b"\x1b[?1049l\r\n$ ");
        let mut shell_after = fed(shell);
        shell_after.feed(b"\r\n$ ");
        assert_eq!(restored.contents(), shell_after.contents());
        assert_eq!(restored.parser.screen().cursor_position(), shell_after.parser.screen().cursor_position());
    }

    /// A program draws lines and corners by switching to DEC Special Graphics and writing letters: a screen shows
    /// the lines, and one restored from it goes on drawing them while the program has not switched back.
    #[test]
    fn line_drawing_shows_as_the_lines_and_a_restored_screen_goes_on_drawing_them() {
        let mut screen = fed(b"\x1b(0lqqk\x1b(B box\r\n\x1b(0x");

        let mut restored = restored(&screen);

        assert!(screen.contents().starts_with("┌──┐ box\n│"), "{:?}", screen.contents());
        restored.feed(b"  x\x1b(B x");
        screen.feed(b"  x\x1b(B x");
        assert!(restored.contents().contains("│  │ x"), "{:?}", restored.contents());
        assert_eq!(restored.contents(), screen.contents());
        // The second set, shifted to and from.
        let shifted = fed(b"\x1b)0a\x0eq\x0fq");
        assert!(shifted.contents().starts_with("a─q"), "{:?}", shifted.contents());
    }

    /// How keys are to be sent, as a program set it, comes back with the screen, so that the keys typed into a
    /// restored screen reach the program as it asked.
    #[test]
    fn the_modes_a_program_set_for_its_keys_come_back_with_the_screen() {
        let set = b"\x1b[?1h\x1b[?2004h\x1b[?1004h\x1b[>4;2m\x1b[=5;1u\x1b[>7u\x1b[?1049h\x1b[>1u";
        let screen = fed(set);

        let restored = restored(&screen);

        let (modes, kept) = (restored.parser.callbacks(), restored.parser.screen());
        assert!(kept.application_cursor() && kept.bracketed_paste() && kept.alternate_screen());
        assert!(modes.focus);
        assert_eq!(modes.other_keys, 2);
        assert_eq!((modes.kitty[0].flags, &modes.kitty[0].pushed[..]), (7, &[5][..]));
        assert_eq!((modes.kitty[1].flags, &modes.kitty[1].pushed[..]), (1, &[0][..]));
        let mut popped = restored;
        popped.feed(b"\x1b[<u\x1b[?1049l\x1b[<u\x1b[>4m\x1b[?1004l");
        let modes = popped.parser.callbacks();
        assert_eq!((modes.kitty[1].flags, modes.kitty[0].flags, modes.other_keys, modes.focus), (0, 5, 0, false));
    }

    /// A full reset puts back every mode and set the terminal starts with, those kept beside the emulator too.
    #[test]
    fn a_full_reset_forgets_every_mode_and_set() {
        let screen = fed(b"\x1b(0\x1b[?1004h\x1b[=3u\x1b[>4;1m\x1bcq");

        let modes = screen.parser.callbacks();

        assert_eq!((modes.focus, modes.kitty[0].flags, modes.other_keys), (false, 0, 0));
        assert!(screen.contents().starts_with('q'));
        assert_eq!(screen.snapshot(), fed(b"q").snapshot());
    }

    /// Only the screens are kept: lines scrolled off them are gone, so what a terminal keeps, and its snapshot, stays
    /// within what its size holds however much its programs write, and a size asked beyond the largest is cut to it.
    #[test]
    fn what_a_screen_keeps_is_bounded_by_its_size_however_much_is_written() {
        let mut screen = Screen::new(SIZE);
        for line in 0..20_000 {
            screen.feed(format!("line {line} of a long output\r\n").as_bytes());
        }

        let snapshot = screen.snapshot();

        assert!(snapshot.len() < 1024, "{} bytes", snapshot.len());
        assert!(screen.contents().contains("line 19999"));
        let huge = Screen::new(TerminalSize { cols: u16::MAX, rows: u16::MAX });
        assert_eq!(huge.size(), LARGEST);
    }
}
