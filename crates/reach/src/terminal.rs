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
    /// The screen as the program has drawn it. A program that draws only what changed can leave a cell as it was,
    /// between the words it draws, so a line it shows need not be drawn as one run of `text`.
    screen: vt100::Parser,
}

impl Drawn {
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
        let shown = vt100::Parser::new(
            rows.try_into().map_err(io::Error::other)?,
            columns.try_into().map_err(io::Error::other)?,
            0,
        );
        let drawn = Drawn { text: Vec::new(), seen: 0, escape: Escape::default(), screen: shown };
        let screen = Arc::new((Mutex::new(drawn), Condvar::new()));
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

    /// Waits until a line of the screen, as the program shows it, holds `text`, whatever an earlier wait matched.
    pub fn wait_until_shown(&self, text: &str, within: Duration) -> Result<(), String> {
        let deadline = Instant::now() + within;
        let (drawn, drawing) = &*self.screen;
        let mut drawn = drawn.lock().expect("the screen is consistent");
        loop {
            let shown = drawn.screen.screen().contents();
            if shown.lines().any(|line| line.contains(text)) {
                return Ok(());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(format!("\"{text}\" was not shown within {within:?}; the screen shows:\n{shown}"));
            }
            drawn = drawing.wait_timeout(drawn, left).expect("the screen is consistent").0;
        }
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
}

fn read_screen(mut output: File, screen: &(Mutex<Drawn>, Condvar)) {
    let mut buffer = [0; 4096];
    // The read fails once the program's side is closed everywhere.
    while let Ok(read @ 1..) = output.read(&mut buffer) {
        let mut drawn = screen.0.lock().expect("the screen is consistent");
        let drawn = &mut *drawn;
        drawn.screen.process(&buffer[..read]);
        for &byte in &buffer[..read] {
            if let Some(byte) = drawn.escape.feed(byte) {
                drawn.text.push(byte);
            }
        }
        screen.1.notify_all();
    }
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
    /// Takes the next byte, and returns it if it is text.
    fn feed(&mut self, byte: u8) -> Option<u8> {
        let (next, text) = match (*self, byte) {
            (Self::Text, 0x1b) => (Self::Start, None),
            (Self::Text, byte) if byte >= 0x20 && byte != 0x7f => (Self::Text, Some(byte)),
            (Self::Text, _) => (Self::Text, None),
            (Self::Start, b'[') => (Self::Control, None),
            (Self::Start, b']' | b'P' | b'_' | b'^' | b'X') => (Self::String, None),
            (Self::Start, 0x20..=0x2f) => (Self::Start, None),
            (Self::Start, _) => (Self::Text, None),
            (Self::Control, 0x40..=0x7e) => (Self::Text, None),
            (Self::Control, _) => (Self::Control, None),
            (Self::String, 0x07) => (Self::Text, None),
            (Self::String, 0x1b) => (Self::StringEnding, None),
            (Self::String, _) => (Self::String, None),
            (Self::StringEnding, b'\\') => (Self::Text, None),
            (Self::StringEnding, _) => (Self::String, None),
        };
        *self = next;
        text
    }
}
