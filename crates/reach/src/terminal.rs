//! A terminal for the interface to run in: a pseudo-terminal whose far end the check types into and reads.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// A pseudo-terminal, with everything the program on it has drawn so far.
pub struct Terminal {
    keyboard: File,
    program_side: Option<OwnedFd>,
    screen: Arc<(Mutex<Drawn>, Condvar)>,
}

struct Drawn {
    /// The text drawn, without the escape sequences that placed and styled it.
    text: Vec<u8>,
    /// How much of `text` an earlier wait has matched.
    seen: usize,
    escape: Escape,
    screen: Screen,
}

impl Drawn {
    fn new(columns: u16, rows: u16) -> Self {
        Self { text: Vec::new(), seen: 0, escape: Escape::default(), screen: Screen::new(columns, rows) }
    }

    fn feed(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            match self.escape.feed(byte) {
                Some(Fed::Text(byte)) => {
                    self.text.push(byte);
                    self.screen.write(byte);
                }
                Some(Fed::Format(byte)) => self.screen.format(byte),
                Some(Fed::Parameter(byte)) => self.screen.parameters.push(byte),
                Some(Fed::Final(byte)) => self.screen.control(byte),
                None => {}
            }
        }
    }

    fn take(&mut self, text: &str) -> bool {
        let unseen = &self.text[self.seen..];
        match unseen.windows(text.len()).position(|window| window == text.as_bytes()) {
            Some(at) => {
                self.seen += at + text.len();
                true
            }
            None => false,
        }
    }
}

/// What the terminal shows, cell by cell, as a terminal keeps it: each character the program writes goes in the cell
/// under the cursor, which its control sequences move, and stays until another is written over it. A program that
/// draws only what changed since the frame before writes nothing of what stays the same, so what shows is known only
/// from every frame together. Each character takes one column, as each the interface draws in the conversations does.
struct Screen {
    cells: Vec<Vec<char>>,
    /// Where the cursor is, from the top left; at the end of a row once a character was written in its last column,
    /// so that the next one written goes at the start of the next row.
    row: usize,
    column: usize,
    /// The bytes of a character written in part.
    character: Vec<u8>,
    /// The parameters of the control sequence being read.
    parameters: Vec<u8>,
}

impl Screen {
    fn new(columns: u16, rows: u16) -> Self {
        let blank = vec![' '; usize::from(columns.max(1))];
        let cells = vec![blank; usize::from(rows.max(1))];
        Self { cells, row: 0, column: 0, character: Vec::new(), parameters: Vec::new() }
    }

    /// Whether every one of `texts` shows, each within a row.
    fn shows(&self, texts: &[&str]) -> bool {
        let rows = self.rows();
        texts.iter().all(|text| rows.iter().any(|row| row.contains(text)))
    }

    fn rows(&self) -> Vec<String> {
        self.cells.iter().map(|row| row.iter().collect::<String>().trim_end().to_owned()).collect()
    }

    fn write(&mut self, byte: u8) {
        self.character.push(byte);
        let character = match std::str::from_utf8(&self.character) {
            Ok(written) => written.chars().next().unwrap_or(char::REPLACEMENT_CHARACTER),
            Err(error) if error.error_len().is_none() => return,
            Err(_) => char::REPLACEMENT_CHARACTER,
        };
        self.character.clear();
        if self.column == self.cells[0].len() {
            self.column = 0;
            self.line_feed();
        }
        self.cells[self.row][self.column] = character;
        self.column += 1;
    }

    fn format(&mut self, byte: u8) {
        match byte {
            b'\r' => self.column = 0,
            b'\n' => self.line_feed(),
            0x08 => self.column = self.column.saturating_sub(1),
            _ => {}
        }
    }

    fn line_feed(&mut self) {
        if self.row + 1 < self.cells.len() {
            self.row += 1;
        } else {
            let blank = vec![' '; self.cells[0].len()];
            self.cells.remove(0);
            self.cells.push(blank);
        }
    }

    /// Acts on the control sequence that ends in `last`: one that places the cursor, or erases to the end of its row
    /// or of the screen, or all of it. The others, which style what is written or ask the terminal something, and the
    /// private ones, change nothing that shows.
    fn control(&mut self, last: u8) {
        let parameters = std::mem::take(&mut self.parameters);
        if parameters.first().is_some_and(|first| matches!(first, b'?' | b'>' | b'<' | b'=')) {
            return;
        }
        let numbers: Vec<usize> = parameters
            .split(|&byte| byte == b';')
            .map(|number| std::str::from_utf8(number).ok().and_then(|number| number.parse().ok()).unwrap_or(0))
            .collect();
        let number = |at: usize| numbers.get(at).copied().unwrap_or(0);
        let (rows, columns) = (self.cells.len(), self.cells[0].len());
        match last {
            b'H' | b'f' => {
                self.row = number(0).max(1).min(rows) - 1;
                self.column = number(1).max(1).min(columns) - 1;
            }
            b'J' | b'K' if number(0) == 0 => {
                let (row, column) = (self.row, self.column.min(columns));
                self.cells[row][column..].fill(' ');
                let below = if last == b'J' { row + 1 } else { rows };
                self.cells[below..].iter_mut().for_each(|row| row.fill(' '));
            }
            b'J' if matches!(number(0), 2 | 3) => self.cells.iter_mut().for_each(|row| row.fill(' ')),
            _ => {}
        }
    }
}

impl Terminal {
    pub fn open(columns: u16, rows: u16) -> io::Result<Self> {
        let size = libc::winsize { ws_row: rows, ws_col: columns, ws_xpixel: 0, ws_ypixel: 0 };
        let (mut ours, mut theirs) = (0, 0);
        // SAFETY: both descriptors and the size are valid for the call, and no name is asked for.
        if unsafe { libc::openpty(&mut ours, &mut theirs, std::ptr::null_mut(), std::ptr::null(), &size) } == -1 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: openpty made both, and nothing else owns them.
        let (ours, theirs) = unsafe { (OwnedFd::from_raw_fd(ours), OwnedFd::from_raw_fd(theirs)) };
        for fd in [&ours, &theirs] {
            // Neither end is any other program's to inherit.
            // SAFETY: fcntl on a descriptor this owns.
            unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
        }
        let keyboard = File::from(ours.try_clone()?);
        let screen = Arc::new((Mutex::new(Drawn::new(columns, rows)), Condvar::new()));
        let drawing = Arc::clone(&screen);
        std::thread::spawn(move || read_screen(File::from(ours), &drawing));
        Ok(Self { keyboard, program_side: Some(theirs), screen })
    }

    /// Makes `command` run with this terminal as its controlling terminal and its standard streams. A terminal runs
    /// one program.
    pub fn attach(&mut self, command: &mut Command) -> io::Result<()> {
        let theirs = self.program_side.take().ok_or_else(|| io::Error::other("the terminal already has a program"))?;
        command.stdin(Stdio::from(theirs.try_clone()?)).stdout(Stdio::from(theirs.try_clone()?)).stderr(theirs);
        // SAFETY: the closure runs in the forked child and only makes system calls.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 || libc::ioctl(0, libc::TIOCSCTTY, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(())
    }

    pub fn type_keys(&mut self, keys: &[u8]) -> io::Result<()> {
        self.keyboard.write_all(keys)
    }

    /// Whether `text` has been drawn after whatever an earlier wait matched, matching it if it has.
    pub fn take(&self, text: &str) -> bool {
        self.screen.0.lock().expect("the screen is consistent").take(text)
    }

    /// Whether `text` has ever been drawn, whatever an earlier wait matched.
    pub fn drew(&self, text: &str) -> bool {
        let drawn = self.screen.0.lock().expect("the screen is consistent");
        drawn.text.windows(text.len()).any(|window| window == text.as_bytes())
    }

    /// Waits until `text` is drawn after whatever an earlier wait matched.
    pub fn wait_for(&self, text: &str, within: Duration) -> Result<(), String> {
        let deadline = Instant::now() + within;
        let (drawn, drawing) = &*self.screen;
        let mut drawn = drawn.lock().expect("the screen is consistent");
        loop {
            if drawn.take(text) {
                return Ok(());
            }
            let unseen = &drawn.text[drawn.seen..];
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                let tail = String::from_utf8_lossy(&unseen[unseen.len().saturating_sub(400)..]);
                return Err(format!("\"{text}\" was not drawn within {within:?}; the last text drawn was {tail:?}"));
            }
            drawn = drawing.wait_timeout(drawn, left).expect("the screen is consistent").0;
        }
    }

    /// Waits until every one of `texts` shows on the screen, each within a row, however and whenever it was drawn.
    pub fn wait_until_shown(&self, texts: &[&str], within: Duration) -> Result<(), String> {
        let deadline = Instant::now() + within;
        let (drawn, drawing) = &*self.screen;
        let mut drawn = drawn.lock().expect("the screen is consistent");
        loop {
            if drawn.screen.shows(texts) {
                return Ok(());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                let rows = drawn.screen.rows();
                let shown: Vec<&str> = rows.iter().map(|row| row.trim()).filter(|row| !row.is_empty()).collect();
                return Err(format!("{texts:?} did not show within {within:?}; the screen showed {shown:?}"));
            }
            drawn = drawing.wait_timeout(drawn, left).expect("the screen is consistent").0;
        }
    }
}

fn read_screen(mut output: File, screen: &(Mutex<Drawn>, Condvar)) {
    let mut buffer = [0; 4096];
    // The read fails once the program's side is closed everywhere.
    while let Ok(read @ 1..) = output.read(&mut buffer) {
        screen.0.lock().expect("the screen is consistent").feed(&buffer[..read]);
        screen.1.notify_all();
    }
}

/// What a byte a terminal program writes is: text, a control such as a line feed, or a part of a control sequence,
/// a parameter of it or the final byte that says what it does.
enum Fed {
    Text(u8),
    Format(u8),
    Parameter(u8),
    Final(u8),
}

/// Where the reader is in the escape sequences a terminal program writes.
#[derive(Default, Clone, Copy)]
enum Escape {
    #[default]
    Text,
    /// An escape, which ends at its first byte that is not an intermediate one.
    Start,
    /// A control sequence, which ends at its final byte.
    Control,
    /// A string, such as a window title or a query, which ends at a bell or a string terminator.
    String,
    /// An escape in a string, which ends the string if a backslash follows.
    StringEnding,
}

impl Escape {
    /// Takes the next byte, and says what it is, but for one of an escape, or a string, that shows nothing.
    fn feed(&mut self, byte: u8) -> Option<Fed> {
        let (next, fed) = match (*self, byte) {
            (Self::Text, 0x1b) => (Self::Start, None),
            (Self::Text, byte) if byte >= 0x20 && byte != 0x7f => (Self::Text, Some(Fed::Text(byte))),
            (Self::Text, byte) => (Self::Text, Some(Fed::Format(byte))),
            (Self::Start, b'[') => (Self::Control, None),
            (Self::Start, b']' | b'P' | b'_' | b'^' | b'X') => (Self::String, None),
            (Self::Start, 0x20..=0x2f) => (Self::Start, None),
            (Self::Start, _) => (Self::Text, None),
            (Self::Control, 0x40..=0x7e) => (Self::Text, Some(Fed::Final(byte))),
            (Self::Control, byte) => (Self::Control, Some(Fed::Parameter(byte))),
            (Self::String, 0x07) => (Self::Text, None),
            (Self::String, 0x1b) => (Self::StringEnding, None),
            (Self::String, _) => (Self::String, None),
            (Self::StringEnding, b'\\') => (Self::Text, None),
            (Self::StringEnding, _) => (Self::String, None),
        };
        *self = next;
        fed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_screen_drawn_again_only_where_it_changed_shows_what_it_showed_beside_the_change() {
        let mut drawn = Drawn::new(100, 30);
        drawn.feed(b"\x1b[?2026h\x1b[2;2H\x1b[1mModel\x1b[0m\x1b[4;2H    Other\x1b[4;24H  The other\x1b[?2026l");
        assert!(drawn.take("The other"));
        drawn.feed(b"\x1b[?2026h\x1b[2;7H \xc2\xb7 Default refused\x1b[0m\x1b[?2026l");
        assert!(drawn.screen.shows(&["Model \u{b7} Default refused", "Other", "The other"]));
        assert!(!drawn.screen.shows(&["Model Default"]));
    }

    #[test]
    fn a_row_written_to_its_last_column_stays_where_it_is_until_more_is_written() {
        let mut drawn = Drawn::new(4, 2);
        drawn.feed(b"\x1b[2;1Hkeys\x1b[1;1Hbar");
        assert_eq!(drawn.screen.rows(), ["bar", "keys"]);
        drawn.feed(b"\x1b[2;1Hkeys!");
        assert_eq!(drawn.screen.rows(), ["keys", "!"]);
    }
}
