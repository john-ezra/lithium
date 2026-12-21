//! `vt100` leaves out two things a true screen needs: the DEC Special Graphics line-drawing characters, which it draws
//! as the letters that stand for them, and the modes of how keys are sent that came after it: the kitty keyboard's
//! flags, xterm's modified keys, and focus reporting. The characters are translated here before it sees them, and the
//! modes are kept beside it. So is the history, the rows scrolled off the top of the main screen, which the emulator
//! hands over as each goes and which is kept within bounds of its own, as written out again, so that it costs what its
//! text does rather than a whole row of cells for each. It goes and is forgotten as the interface's emulator forgets
//! its own. What is handed on ends at the last whole character or sequence, so that a client given a snapshot and then
//! what follows is never given the tail of one as text.

use lithium_protocol::TerminalSize;
use std::collections::VecDeque;
use std::fmt;
use std::num::NonZeroU16;
use vt100::capture::{BasicFormattedCaptureState, RowContents};

/// Whatever a client asks, which bounds what the screens keep.
pub(crate) const LARGEST: TerminalSize = TerminalSize { cols: 512, rows: 256 };

/// More than any sequence but a string that carries data, such as an image or a clipboard write, which would otherwise
/// hold back everything after it until it ended. Handing on its beginning instead would leave a client that comes as it
/// goes on drawing the rest as text.
const HELD_BACK: usize = 64 * 1024;

/// The history T3 Code keeps of each terminal: the newest 5,000 rows, and of those no more than 8 MiB.
const HISTORY_ROWS: usize = 5_000;
pub(super) const HISTORY_BYTES: usize = 8 << 20;

pub(crate) struct Screen {
    parser: vt100::Parser<Beside>,
    charsets: Charsets,
    /// Taken since the last whole character or sequence, and yet to be handed on.
    held: Vec<u8>,
    /// A sequence longer than [`HELD_BACK`] is under way, and none of it is handed on.
    passing_over: bool,
}

impl Screen {
    pub(crate) fn new(size: TerminalSize) -> Self {
        let (rows, cols) = dimensions(size);
        Self {
            parser: vt100::Parser::new_with_callbacks(rows, cols, 0, Beside::default()),
            charsets: Charsets::default(),
            held: Vec::new(),
            passing_over: false,
        }
    }

    /// Drawn at `at` as `written` drew it, then at `size`, which keeps in its history whatever no longer fits. It goes on
    /// as T3 Code's terminal goes on from the history it takes up: on the main screen whatever program left it on the
    /// alternate one, and with how keys and the mouse are sent as they are in a terminal new, so that the shell started
    /// after is sent none in a form a program before it asked for. The alternate screen keeps its own cursor, so leaving
    /// it puts the main screen's back where it stood, however the program came to it.
    pub(crate) fn taken_up(written: &[u8], at: TerminalSize, size: TerminalSize) -> Self {
        let mut screen = Self::new(at);
        let _ = screen.feed(written);
        // Ends whatever sequence the file was cut in, as a daemon that ended as it wrote leaves it.
        screen.parser.process(b"\x1b\\");
        if screen.parser.screen().alternate_screen() {
            screen.parser.process(b"\x1b[?47l");
        }
        screen.parser.process(b"\x1b[?1;9;1000;1002;1003;1005;1006;2004l\x1b[?25h\x1b>");
        screen.parser.callbacks_mut().modes = Modes::default();
        (screen.charsets, screen.held, screen.passing_over) = (Charsets::default(), Vec::new(), false);
        screen.resize(size);
        screen
    }

    /// A sequence that goes past [`HELD_BACK`] is passed over up to where it ends, at its last byte or at an escape
    /// that begins another.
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
                Scanned::Reset => *self.reach(&mut translated, byte) = Beside::default(),
                Scanned::ErasesHistory => self.reach(&mut translated, byte).history = History::default(),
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

    /// Has the emulator take what is translated, `byte` last, so that what is kept beside it changes where it does.
    fn reach(&mut self, translated: &mut Vec<u8>, byte: u8) -> &mut Beside {
        translated.push(byte);
        self.parser.process(translated);
        translated.clear();
        self.parser.callbacks_mut()
    }

    pub(crate) fn resize(&mut self, size: TerminalSize) {
        let (rows, cols) = dimensions(size);
        self.parser.set_size(rows, cols);
    }

    #[cfg(windows)]
    pub(crate) fn cursor(&self) -> (u16, u16) {
        self.parser.screen().cursor_position()
    }

    pub(crate) fn size(&self) -> TerminalSize {
        let (rows, cols) = self.parser.screen().size();
        TerminalSize { cols: cols.get(), rows: rows.get() }
    }

    pub(crate) fn snapshot(&self) -> Vec<u8> {
        let screen = self.parser.screen();
        let Beside { modes, history } = self.parser.callbacks();
        let mut snapshot = Vec::new();
        history.write(screen.size().0.get(), &mut snapshot);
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

pub(crate) fn fitted(size: TerminalSize) -> TerminalSize {
    TerminalSize { cols: size.cols.clamp(1, LARGEST.cols), rows: size.rows.clamp(1, LARGEST.rows) }
}

/// Rows first, as the emulator takes it.
fn dimensions(size: TerminalSize) -> (NonZeroU16, NonZeroU16) {
    let TerminalSize { cols, rows } = fitted(size);
    (NonZeroU16::new(rows).expect("fitted"), NonZeroU16::new(cols).expect("fitted"))
}

/// What the emulator does not keep.
#[derive(Default)]
struct Beside {
    modes: Modes,
    history: History,
}

impl vt100::Callbacks for Beside {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        first: Option<u8>,
        _second: Option<u8>,
        params: &[&[u16]],
        last: char,
    ) {
        self.modes.take(screen.alternate_screen(), first, params, last);
    }

    /// The alternate screen keeps no history, as no terminal's does.
    fn on_scroll(&mut self, row: RowContents<'_>, alternate_screen: bool) {
        if !alternate_screen {
            self.history.keep(&row);
        }
    }
}

/// Oldest first.
#[derive(Default)]
struct History {
    rows: VecDeque<Row>,
    /// Of every row's `drawn`.
    bytes: usize,
}

struct Row {
    /// Its text with the attributes it is drawn in, from none, and back to none at its end.
    drawn: String,
    /// It goes on in the next row, as a line too long for the screen does.
    wrapped: bool,
}

impl History {
    fn keep(&mut self, row: &RowContents<'_>) {
        let mut state = BasicFormattedCaptureState::new();
        let mut drawn = String::new();
        // Writing to a string does not fail.
        let _ = row.write_formatted_basic(&mut drawn, &mut state);
        if drawn.contains('\x1b') {
            drawn.push_str("\x1b[m");
        }
        let wrapped = !ends_line(row, &state);
        self.bytes += drawn.len();
        self.rows.push_back(Row { drawn, wrapped });
        while self.rows.len() > HISTORY_ROWS || self.bytes > HISTORY_BYTES {
            let Some(oldest) = self.rows.pop_front() else { break };
            self.bytes -= oldest.drawn.len();
        }
    }

    /// Written to a fresh terminal of `rows`, it puts the rows in the terminal's history and leaves its screen empty,
    /// with the cursor at the top, for the screen to be drawn on. A line the screen goes on with is ended here.
    fn write(&self, rows: u16, out: &mut Vec<u8>) {
        let Some(last) = self.rows.back() else { return };
        for row in &self.rows {
            out.extend_from_slice(row.drawn.as_bytes());
            if !row.wrapped {
                out.extend_from_slice(b"\r\n");
            }
        }
        if last.wrapped {
            out.extend_from_slice(b"\r\n");
        }
        // From any row the cursor stands on, this many line feeds scroll the rows above it, and no others, off the top.
        out.extend(std::iter::repeat_n(b'\n', usize::from(rows) - 1));
    }
}

/// The emulator says whether a row ends its line only by beginning what it writes of the next row with a line break.
/// Asked to write the row again, a writer that stops at the first thing written learns it without the row's being
/// written.
fn ends_line(row: &RowContents<'_>, after: &BasicFormattedCaptureState) -> bool {
    struct First(bool);
    impl fmt::Write for First {
        fn write_str(&mut self, written: &str) -> fmt::Result {
            self.0 = written.starts_with('\n');
            Err(fmt::Error)
        }
    }
    let mut first = First(false);
    let _ = row.write_formatted_basic(&mut first, &mut after.clone());
    first.0
}

/// The modes of how keys are sent that the emulator does not keep.
#[derive(Default)]
struct Modes {
    focus: bool,
    /// xterm's level of modified keys: 0 for none.
    other_keys: u16,
    /// The main screen's, then the alternate screen's, since each keeps its own.
    kitty: [Kitty; 2],
}

#[derive(Default)]
struct Kitty {
    flags: u16,
    pushed: Vec<u16>,
}

/// Beyond it the oldest go, as kitty bounds its own.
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

    /// Takes a control sequence the emulator left alone.
    fn take(&mut self, alternate: bool, first: Option<u8>, params: &[&[u16]], last: char) {
        let param = |at: usize| params.get(at).and_then(|param| param.first().copied());
        let kitty = &mut self.kitty[usize::from(alternate)];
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

/// Reads the bytes as `vte`, the emulator's parser, does, to find the text outside every sequence and where each
/// sequence ends; but for where a lone string terminator of eight bits ends a string, which the two emulators read
/// differently, and which this reads as the interface's emulator does.
#[derive(Default)]
struct Charsets {
    scan: Scan,
    graphics: [bool; 2],
    shifted: bool,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Scan {
    #[default]
    Ground,
    /// `left` more bytes to come, the next of them within `next`.
    Character {
        left: u8,
        next: (u8, u8),
    },
    /// Ended by a byte that is neither intermediate nor control.
    Escape,
    /// `designating` is the set, G0 or G1, that the final byte designates, where the first intermediate byte named it
    /// and no other came after.
    Intermediate {
        designating: Option<usize>,
    },
    Control(SoFar),
    /// Until its final byte begins its data.
    DeviceControl(Header),
    /// Ends at an escape, and so at the string terminator of seven bits.
    DeviceData,
    /// Such as a window's title. Ends at a bell or an escape.
    Command,
    /// Ends at an escape or at the string terminator of eight bits.
    String,
}

/// As much of a control sequence's parameters as tells whether it is `CSI 3 J`, which erases the history.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SoFar {
    Nothing,
    Three,
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Header {
    Entry,
    Parameters,
    Intermediates,
    /// Parameters after intermediate bytes, or a private marker after parameters: its data has no beginning, and only a
    /// string terminator ends it.
    Ignored,
}

enum Scanned {
    Byte(u8),
    /// The character the byte draws in DEC Special Graphics.
    Drawn(char),
    /// The byte itself, which ends a full reset of the terminal.
    Reset,
    /// The byte itself, which ends a sequence that erases the history.
    ErasesHistory,
    /// A lone string terminator of eight bits that ends the string under way, as the interface's emulator reads it, and
    /// the emulator here reads only the terminator of seven, an escape and a backslash, as doing so.
    Ends,
    /// A lone string terminator of eight bits that is data in the string under way, as the interface's emulator reads
    /// it, and the emulator here would end the string at, so it is not given it.
    Data,
}

impl Charsets {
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
            // Control bytes are carried out between and within escapes and control sequences, and passed over in
            // strings.
            (Scan::Ground | Scan::Escape | Scan::Intermediate { .. } | Scan::Control(_), 0x0e | 0x0f) => {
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
            (Scan::Escape, b'[') => (Scan::Control(SoFar::Nothing), Scanned::Byte(byte)),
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
            (Scan::Control(SoFar::Three), b'J') => (Scan::Ground, Scanned::ErasesHistory),
            (Scan::Control(_), 0x40..=0x7e) => (Scan::Ground, Scanned::Byte(byte)),
            (Scan::Control(SoFar::Nothing), b'3') => (Scan::Control(SoFar::Three), Scanned::Byte(byte)),
            (Scan::Control(_), 0x20..=0x3f) => (Scan::Control(SoFar::Other), Scanned::Byte(byte)),
            (Scan::DeviceControl(header), _) if header != Header::Ignored => {
                (Scan::DeviceControl(header).after(byte), Scanned::Byte(byte))
            }
            (Scan::Command, 0x07) => (Scan::Ground, Scanned::Byte(byte)),
            (Scan::String, 0x9c) => (Scan::Ground, Scanned::Ends),
            (Scan::DeviceData, 0x9c) => (Scan::DeviceData, Scanned::Data),
            (scan, _) => (scan, Scanned::Byte(byte)),
        };
        self.scan = next;
        scanned
    }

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

/// Reads UTF-8 as Rust does, since `vte` reads with it.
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

/// From `_` to `~`, as xterm and Ghostty draw it.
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

    fn restored(screen: &Screen) -> Screen {
        fed(&screen.snapshot())
    }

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

    #[test]
    fn the_modes_a_program_set_for_its_keys_come_back_with_the_screen() {
        let set = b"\x1b[?1h\x1b[?2004h\x1b[?1004h\x1b[>4;2m\x1b[=5;1u\x1b[>7u\x1b[?1049h\x1b[>1u";
        let screen = fed(set);

        let restored = restored(&screen);

        let (modes, kept) = (&restored.parser.callbacks().modes, restored.parser.screen());
        assert!(kept.application_cursor() && kept.bracketed_paste() && kept.alternate_screen());
        assert!(modes.focus);
        assert_eq!(modes.other_keys, 2);
        assert_eq!((modes.kitty[0].flags, &modes.kitty[0].pushed[..]), (7, &[5][..]));
        assert_eq!((modes.kitty[1].flags, &modes.kitty[1].pushed[..]), (1, &[0][..]));
        let mut popped = restored;
        popped.feed(b"\x1b[<u\x1b[?1049l\x1b[<u\x1b[>4m\x1b[?1004l");
        let modes = &popped.parser.callbacks().modes;
        assert_eq!((modes.kitty[1].flags, modes.kitty[0].flags, modes.other_keys, modes.focus), (0, 5, 0, false));
    }

    #[test]
    fn a_full_reset_forgets_every_mode_and_set() {
        let screen = fed(b"\x1b(0\x1b[?1004h\x1b[=3u\x1b[>4;1m\x1bcq");

        let modes = &screen.parser.callbacks().modes;

        assert_eq!((modes.focus, modes.kitty[0].flags, modes.other_keys), (false, 0, 0));
        assert!(screen.contents().starts_with('q'));
        assert_eq!(screen.snapshot(), fed(b"q").snapshot());
    }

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

    /// 0x9c is also the last byte of a UTF-8 character such as `Ü`. Which strings it ends was found by writing each to
    /// the interface's emulator.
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

    /// Everything a terminal holds, its history and then its screen, without the attributes it is drawn in.
    fn held(parser: &vt100::Parser<impl vt100::Callbacks>) -> String {
        let mut held = String::new();
        let mut state = BasicFormattedCaptureState::new();
        let range = vt100::capture::BasicFormattedCaptureRange::Full(&mut state);
        parser.screen().write_contents_formatted_basic(&mut held, range).unwrap();
        vt100::capture::basic_formatted_to_plain(&held).collect()
    }

    #[test]
    fn a_client_given_a_snapshot_holds_what_one_that_watched_throughout_holds() {
        let mut written = [b"long ".repeat(15).as_slice(), b"end\r\n"].concat();
        for line in 0..12 {
            written.extend_from_slice(format!("\x1b[3{}mline {line}\x1b[m plain\r\n", line % 8).as_bytes());
        }
        written.extend_from_slice(b"\x1b[?1049h\x1b[Hin the editor\r\n\r\n\r\n\r\n\r\n\r\n\r\n\x1b[?1049l");
        written.extend_from_slice(b"after\r\n$ ");
        let mut screen = Screen::new(SIZE);
        let (rows, cols) = dimensions(SIZE);
        let mut watched = vt100::Parser::new(rows, cols, 1000);
        let mut handed = screen.feed(&written[..40]);
        handed.extend(screen.feed(&written[40..]));
        watched.process(&handed);

        let mut client = vt100::Parser::new(rows, cols, 1000);
        client.process(&screen.snapshot());

        assert_eq!(held(&client), held(&watched));
        assert!(held(&client).contains("line 0 plain\nline 1"), "{}", held(&client));
        assert!(!held(&client).contains("editor"), "{}", held(&client));
        assert_eq!(client.screen().contents_formatted(), watched.screen().contents_formatted());
        assert_eq!(client.screen().cursor_position(), watched.screen().cursor_position());
    }

    #[test]
    fn what_a_screen_keeps_is_bounded_however_much_is_written() {
        let mut lines = Screen::new(SIZE);
        let mut wide = Screen::new(LARGEST);
        for line in 0..20_000 {
            lines.feed(format!("line {line} of a long output\r\n").as_bytes());
        }
        let colored: String = (0..LARGEST.cols).map(|at| format!("\x1b[3{}mx", at % 8)).collect();
        for _ in 0..HISTORY_ROWS {
            wide.feed(format!("{colored}\r\n").as_bytes());
        }

        let history = |screen: &Screen| {
            let History { rows, bytes } = &screen.parser.callbacks().history;
            (rows.len(), *bytes, rows.iter().map(|row| row.drawn.len()).sum::<usize>())
        };

        assert_eq!(history(&lines).0, HISTORY_ROWS);
        assert!(lines.snapshot().starts_with(format!("line {} of", 20_000 - HISTORY_ROWS - 5).as_bytes()));
        assert!(lines.contents().contains("line 19999"));
        let (rows, bytes, counted) = history(&wide);
        assert!(rows < HISTORY_ROWS && bytes <= HISTORY_BYTES && bytes == counted, "{rows} rows, {bytes} bytes");
        assert!(bytes > HISTORY_BYTES - 8 * usize::from(LARGEST.cols), "{bytes} bytes");
        let huge = Screen::new(TerminalSize { cols: u16::MAX, rows: u16::MAX });
        assert_eq!(huge.size(), LARGEST);
    }
}
