use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub struct Terminal {
    keyboard: File,
    program_side: Option<OwnedFd>,
    screen: Arc<(Mutex<vt100::Parser>, Condvar)>,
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
        let screen = Arc::new((Mutex::new(shown), Condvar::new()));
        let drawing = Arc::clone(&screen);
        std::thread::spawn(move || read_screen(File::from(ours), &drawing));
        Ok(Self { keyboard, program_side: Some(theirs), screen })
    }

    /// A terminal runs one program.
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

    pub fn wait_for(&self, text: &str, within: Duration) -> Result<(), String> {
        let deadline = Instant::now() + within;
        let (drawn, drawing) = &*self.screen;
        let mut drawn = drawn.lock().expect("the screen is consistent");
        loop {
            let shown = drawn.screen().contents();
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
}

fn read_screen(mut output: File, screen: &(Mutex<vt100::Parser>, Condvar)) {
    let mut buffer = [0; 4096];
    // The read fails once the program's side is closed everywhere.
    while let Ok(read @ 1..) = output.read(&mut buffer) {
        let mut drawn = screen.0.lock().expect("the screen is consistent");
        drawn.process(&buffer[..read]);
        screen.1.notify_all();
    }
}
