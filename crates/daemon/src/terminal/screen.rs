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
//!
//! The screen's state, and so its snapshot, ends at the last whole character or sequence written: the emulator holds
//! the start of one that is yet to end, which shows nothing until it has. What the screen hands on of what it took ends
//! there too, and it holds back the rest until it ends, so that a client given its snapshot and then what it hands
//! on is given each character and sequence whole, never the tail of one as text; and of a sequence too long to hold
//! back it hands on nothing. One scanner reads the bytes for that and for the character sets, as the emulator's parser
//! does.

use nullcode_protocol::TerminalSize;
use std::num::NonZeroU16;

/// The most columns and rows a terminal is given, whatever a client asks, which bounds what its screens keep.
pub(crate) const LARGEST: TerminalSize = TerminalSize { cols: 512, rows: 256 };

/// The most of a character or sequence yet to end that is held back from what is handed on, beyond which none of it is
/// handed on, to anyone: more than any but a string that carries data, such as an image or a clipboard write, which
/// would otherwise hold back everything after it for as long as it took to end. Handing on its beginning instead would
/// leave a client that comes as it goes on, given a screen with no sequence under way, drawing the rest as text.
const HELD_BACK: usize = 64 * 1024;

/// What a terminal shows.
pub(crate) struct Screen {
    parser: vt100::Parser<Modes>,
    charsets: Charsets,
    /// What was taken since the last whole character or sequence, which is yet to be handed on.
    held: Vec<u8>,
    /// Whether a sequence longer than [`HELD_BACK`] is under way, none of which is handed on.
    passing_over: bool,
}

impl Screen {
    pub(crate) fn new(size: TerminalSize) -> Self {
        let (rows, cols) = dimensions(size);
        Self {
            parser: vt100::Parser::new_with_callbacks(rows, cols, 0, Modes::default()),
            charsets: Charsets::default(),
            held: Vec::new(),
            passing_over: false,
        }
    }

    /// Takes in what the terminal's programs wrote, and returns what is to be handed on of it, and of what was held
    /// back before: all of it up to where the screen's state now ends, but for a sequence that goes past
    /// [`HELD_BACK`], which is passed over up to where it ends, at its last byte or at an escape that begins another.
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut translated = Vec::with_capacity(bytes.len());
        // Where the bytes taken end at a whole character or sequence.
        let mut whole = None;
        // Where a sequence passed over ends among them.
        let mut resumes = (!self.passing_over).then_some(0);
        for (at, &byte) in bytes.iter().enumerate() {
            if resumes.is_none() && byte == 0x1b {
                resumes = Some(at);
            }
            match self.charsets.next(byte) {
                Scanned::Byte(byte) => translated.push(byte),
                Scanned::Drawn(drawn) => translated.extend_from_slice(drawn.encode_utf8(&mut [0; 4]).as_bytes()),
                Scanned::Ends => translated.extend_from_slice(b"\x1b\\"),
                Scanned::Data => {}
                // A full reset resets what is kept beside the emulator once the emulator has reached it.
                Scanned::Reset => {
                    translated.push(byte);
                    self.parser.process(&translated);
                    translated.clear();
                    *self.parser.callbacks_mut() = Modes::default();
                }
            }
            if self.charsets.is_between() {
                whole = Some(at + 1);
                resumes.get_or_insert(at + 1);
            }
        }
        self.parser.process(&translated);
        let Some(resumes) = resumes else { return Vec::new() };
        self.passing_over = false;
        let mut taken = std::mem::take(&mut self.held);
        let handed = whole.map_or(0, |whole| taken.len() + whole - resumes);
        taken.extend_from_slice(&bytes[resumes..]);
        if taken.len() - handed <= HELD_BACK {
            self.held = taken.split_off(handed);
        } else {
            taken.truncate(handed);
            self.passing_over = true;
        }
        taken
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
/// the main set, G0, or with a shift out, the second, G1, each ASCII or DEC Special Graphics; and where the bytes stand,
/// within a character or a sequence, or between them. It reads the bytes as the emulator's parser does, `vte`'s
/// rendering of DEC's own, to find the letters that are text, outside every sequence, and where each sequence ends;
/// but for where a lone string terminator of eight bits ends a string, which the two emulators read differently, and
/// which it reads as the interface's does, giving the emulator here what makes it read the same.
#[derive(Default)]
struct Charsets {
    scan: Scan,
    graphics: [bool; 2],
    shifted: bool,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Scan {
    /// Between characters and sequences.
    #[default]
    Ground,
    /// Within a character of UTF-8, with `left` more bytes to come, the next of them within `next`.
    Character { left: u8, next: (u8, u8) },
    /// After an escape, which a byte that is neither intermediate nor control ends.
    Escape,
    /// After an escape and its intermediate bytes; with the first naming the set, G0 or G1, that its final byte
    /// designates, if `designating` it and no other intermediate byte came after.
    Intermediate { designating: Option<usize> },
    /// A control sequence, which ends at its final byte.
    Control,
    /// A device control string's parameters and intermediate bytes, until its final byte begins its data.
    DeviceControl(Header),
    /// A device control string's data, which ends at an escape, and so at the string terminator of seven bits.
    DeviceData,
    /// An operating system command, such as a window's title, which ends at a bell or an escape.
    Command,
    /// Another string, which ends at an escape or at the string terminator of eight bits.
    String,
}

/// How far a device control string's parameters and intermediate bytes have come.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Header {
    Entry,
    Parameters,
    Intermediates,
    /// Malformed, with parameters after intermediate bytes, or a private marker after parameters: its data has no
    /// beginning, and only a string terminator ends it.
    Ignored,
}

/// What a byte the charsets read stands for.
enum Scanned {
    /// The byte itself.
    Byte(u8),
    /// This character, which the byte draws in DEC Special Graphics.
    Drawn(char),
    /// The byte itself, which ends a full reset of the terminal.
    Reset,
    /// A lone string terminator of eight bits that ends the string under way, as the interface's emulator reads it,
    /// and the emulator here reads only the terminator of seven, an escape and a backslash, as doing so.
    Ends,
    /// A lone string terminator of eight bits that is data in the string under way, as the interface's emulator reads
    /// it, and the emulator here would end the string at, so it is not given it.
    Data,
}

impl Charsets {
    /// Whether the bytes read so far end between characters and sequences.
    fn is_between(&self) -> bool {
        self.scan == Scan::Ground
    }

    fn next(&mut self, byte: u8) -> Scanned {
        // A byte that cannot go on the character before is read as if the character had ended.
        if let Scan::Character { left, next: (low, high) } = self.scan {
            if (low..=high).contains(&byte) {
                self.scan =
                    if left == 1 { Scan::Ground } else { Scan::Character { left: left - 1, next: (0x80, 0xbf) } };
                return Scanned::Byte(byte);
            }
            self.scan = Scan::Ground;
        }
        let (next, scanned) = match (self.scan, byte) {
            // Anywhere, an escape begins a sequence, ending any that was under way, and a cancel ends it.
            (_, 0x1b) => (Scan::Escape, Scanned::Byte(byte)),
            (_, 0x18 | 0x1a) => (Scan::Ground, Scanned::Byte(byte)),
            // Control bytes are carried out between and within escapes and control sequences, and passed over in strings.
            (Scan::Ground | Scan::Escape | Scan::Intermediate { .. } | Scan::Control, 0x0e | 0x0f) => {
                self.shifted = byte == 0x0e;
                (self.scan, Scanned::Byte(byte))
            }
            (Scan::Ground, 0x5f..=0x7e) if self.graphics[usize::from(self.shifted)] => {
                (Scan::Ground, Scanned::Drawn(SPECIAL_GRAPHICS[usize::from(byte - 0x5f)]))
            }
            (Scan::Ground, _) => (character(byte), Scanned::Byte(byte)),
            (Scan::Character { .. }, _) => unreachable!("a character ends before its next byte is read"),
            (Scan::Escape, b'(') => (Scan::Intermediate { designating: Some(0) }, Scanned::Byte(byte)),
            (Scan::Escape, b')') => (Scan::Intermediate { designating: Some(1) }, Scanned::Byte(byte)),
            (Scan::Escape, 0x20..=0x2f) => (Scan::Intermediate { designating: None }, Scanned::Byte(byte)),
            (Scan::Escape, b'[') => (Scan::Control, Scanned::Byte(byte)),
            (Scan::Escape, b'P') => (Scan::DeviceControl(Header::Entry), Scanned::Byte(byte)),
            (Scan::Escape, b']') => (Scan::Command, Scanned::Byte(byte)),
            (Scan::Escape, b'X' | b'^' | b'_') => (Scan::String, Scanned::Byte(byte)),
            (Scan::Escape, b'c') => {
                *self = Self::default();
                (Scan::Ground, Scanned::Reset)
            }
            (Scan::Escape, 0x30..=0x7e) => (Scan::Ground, Scanned::Byte(byte)),
            (Scan::Intermediate { designating }, 0x30..=0x7e) => {
                if let Some(set) = designating {
                    self.graphics[set] = byte == b'0';
                }
                (Scan::Ground, Scanned::Byte(byte))
            }
            (Scan::Intermediate { .. }, 0x20..=0x2f) => (Scan::Intermediate { designating: None }, Scanned::Byte(byte)),
            (Scan::Control, 0x40..=0x7e) => (Scan::Ground, Scanned::Byte(byte)),
            (Scan::DeviceControl(header), _) if header != Header::Ignored => {
                (Scan::DeviceControl(header).after(byte), Scanned::Byte(byte))
            }
            (Scan::Command, 0x07) => (Scan::Ground, Scanned::Byte(byte)),
            (Scan::String, 0x9c) => (Scan::Ground, Scanned::Ends),
            (Scan::DeviceData, 0x9c) => (Scan::DeviceData, Scanned::Data),
            // Any other byte within a sequence goes on with it.
            (scan, _) => (scan, Scanned::Byte(byte)),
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

impl Scan {
    /// Where a device control string's header stands once `byte` is read in it.
    fn after(self, byte: u8) -> Self {
        let Self::DeviceControl(header) = self else { return self };
        let header = match (header, byte) {
            (_, 0x40..=0x7e) => return Self::DeviceData,
            (Header::Entry | Header::Parameters, 0x20..=0x2f) => Header::Intermediates,
            (Header::Entry, 0x30..=0x3f) | (Header::Parameters, 0x30..=0x3b) => Header::Parameters,
            (Header::Parameters, 0x3c..=0x3f) | (Header::Intermediates, 0x30..=0x3f) => Header::Ignored,
            (header, _) => header,
        };
        Self::DeviceControl(header)
    }
}

/// Where the bytes stand once `byte` is read between characters and sequences: within a character of UTF-8 it begins,
/// as Rust reads UTF-8, which `vte` reads with; or between them, after a character or control of one byte, or one that
/// is no UTF-8 at all.
fn character(byte: u8) -> Scan {
    let (left, next) = match byte {
        0xc2..=0xdf => (1, (0x80, 0xbf)),
        0xe0 => (2, (0xa0, 0xbf)),
        0xed => (2, (0x80, 0x9f)),
        0xe1..=0xef => (2, (0x80, 0xbf)),
        0xf0 => (3, (0x90, 0xbf)),
        0xf4 => (3, (0x80, 0x8f)),
        0xf1..=0xf3 => (3, (0x80, 0xbf)),
        _ => return Scan::Ground,
    };
    Scan::Character { left, next }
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
        let _ = screen.feed(bytes);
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

    /// A client given the snapshot and then what is handed on after it shows what the terminal shows, wherever
    /// what was written is cut, within a character of UTF-8 or a sequence: what is handed on joins the snapshot at
    /// a whole one, and all that was written is handed on, in order, once it has ended.
    #[test]
    fn what_is_handed_on_after_a_snapshot_joins_it_at_a_whole_character_and_sequence() {
        let written =
            "é 中 😀 \x1b[1;31mred\x1b[0m \x1b]0;title\x07\x1b]2;other\x1b\\\x1bP1$qm\x1b\\\x1b(0lqk\x1b(B end"
                .as_bytes();
        for cut in 0..=written.len() {
            let mut screen = Screen::new(SIZE);
            // Cut once more, a byte on, so that what is held back is taken up again by what does not end it either.
            let more = (cut + 1).min(written.len());
            let before = [screen.feed(&written[..cut]), screen.feed(&written[cut..more])].concat();
            let snapshot = screen.snapshot();
            let after = screen.feed(&written[more..]);

            let mut client = fed(&snapshot);
            client.feed(&after);
            let whole = fed(written);
            assert_eq!(
                client.parser.screen().contents_formatted(),
                whole.parser.screen().contents_formatted(),
                "{cut}"
            );
            assert_eq!([before, after].concat(), written, "{cut}");
        }
    }

    /// A sequence longer than what is held back, as a clipboard write or an image may be, is handed on to no one,
    /// in part or whole, so that a client given the snapshot as it goes on, and then what is handed on, shows what one
    /// given everything shows; whether it ends at the end of a string, or at an escape that begins another sequence,
    /// which is handed on.
    #[test]
    fn a_client_that_comes_during_a_sequence_longer_than_is_held_back_shows_what_one_there_throughout_shows() {
        let long = vec![b'A'; HELD_BACK + 100];
        for (name, start, end) in [
            ("clipboard", &b"text\x1b]52;c;"[..], &b"\x07after"[..]),
            ("image", b"text\x1b_Gf=100;", b"\x1b\\after"),
            ("cut short", b"text\x1b]52;c;", b"\x1b[31mred"),
        ] {
            let written = [start, &long, end].concat();
            // Past the bound, partway through the sequence.
            let joins = start.len() + HELD_BACK + 50;
            let mut screen = Screen::new(SIZE);
            let mut continuous = Screen::new(SIZE);

            let before = screen.feed(&written[..joins]);
            let mut late = fed(&screen.snapshot());
            let after = screen.feed(&written[joins..]);
            continuous.feed(&before);
            continuous.feed(&after);
            late.feed(&after);

            let shown = |screen: &Screen| screen.parser.screen().contents_formatted();
            assert_eq!(shown(&late), shown(&continuous), "{name}");
            assert_eq!(shown(&continuous), shown(&fed(&[start, end].concat())), "{name}");
            assert_eq!(before, b"text", "{name}");
        }
    }

    /// What is held back of a sequence yet to end is bounded: past the bound it is passed over, and what follows its
    /// end is handed on.
    #[test]
    fn what_is_held_back_of_a_sequence_yet_to_end_is_bounded() {
        let mut screen = Screen::new(SIZE);

        let started = screen.feed(b"text\x1b]52;c;");
        let data = screen.feed(&vec![b'A'; HELD_BACK]);

        assert_eq!(started, b"text");
        assert_eq!(data, b"");
        assert_eq!(screen.held.len(), 0);
        assert_eq!(screen.feed(b"AA\x07after"), b"after");
    }

    /// The sets go on after sequences that end as the emulator ends them: a control sequence that an escape cut
    /// short, a string that ends at an escape after an escape, and an operating system command that a bell ends; but
    /// not after a bell in any other string, which goes on, and in which a shift is no shift.
    #[test]
    fn the_sets_go_on_after_each_sequence_as_the_emulator_ends_it() {
        // G0 drawing lines, and G1 drawing lines but only once shifted to.
        let (first, second) = (&b"\x1b(0"[..], &b"\x1b)0"[..]);
        for (sets, sequence, drawn) in [
            (first, &b"\x1b[1\x1b[mq"[..], "─"),
            (first, b"\x1b]0;title\x1b\x1b\\q", "─"),
            (second, b"\x1b]0;title\x07\x0eq", "─"),
            (second, b"\x1bPx\x07\x0e\x1b\\q", "q"),
            (second, b"\x1b_x\x07\x0e\x1b\\q", "q"),
            (second, b"\x1b^x\x07\x0e\x1b\\q", "q"),
            (second, b"\x1bXx\x07\x0e\x1b\\q", "q"),
        ] {
            let screen = fed(&[sets, sequence].concat());

            assert_eq!(screen.contents(), drawn, "{}", sequence.escape_ascii());
        }
    }

    /// A lone 0x9c, the string terminator of eight bits, which in UTF-8 is also the last byte of a character such as
    /// `Ü`, ends a string as the interface's emulator ends it, as found by writing each to it: an application program
    /// command, a privacy message, or a start of string, but neither an operating system command nor a device control
    /// string, which go on to their escape and backslash. So the screen shows what follows such an end, and hands it
    /// on, and holds back what follows the others.
    #[test]
    fn a_lone_string_terminator_of_eight_bits_ends_a_string_as_the_interfaces_emulator_ends_it() {
        for (start, ends) in [
            (&b"\x1b_x"[..], true),
            (b"\x1b^x", true),
            (b"\x1bXx", true),
            (b"\x1b]0;t", false),
            (b"\x1bPq", false),
            (b"\x1bP$q", false),
        ] {
            let mut screen = Screen::new(SIZE);

            let handed = screen.feed(&[b"a", start, b"in\x9cafter"].concat());

            let name = start.escape_ascii();
            let (shown, handed_on) = if ends { ("aafter", 6 + start.len() + 3) } else { ("a", 1) };
            assert_eq!(screen.contents(), shown, "{name}");
            assert_eq!(handed.len(), handed_on, "{name}");
            screen.feed(b"\x1b\\more");
            assert!(screen.contents().ends_with("more"), "{name}");
        }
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
