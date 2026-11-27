//! A pseudo-terminal: the daemon holds its master side, and the shell is given the other, as its terminal.
//!
//! The calls are written from the `libc` crate's declarations for both systems the daemon runs on, which differ:
//! `ioctl` takes its request as an unsigned long on both, and the size requests are declared so, but macOS declares
//! its request for a terminal's name an unsigned int. Linux opens the terminal side through the master, by a request
//! macOS lacks, which names no path, so it cannot open another terminal than the master's, as a path to one in
//! another mount of the terminals' filesystem would; macOS opens it by the name the master gives it.

use nullcode_protocol::TerminalSize;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;

/// The two sides of a pseudo-terminal.
pub(crate) struct Pty {
    /// What the daemon reads the programs' output from, and writes what is typed to, without waiting.
    pub master: File,
    /// The terminal the shell is given.
    pub terminal: OwnedFd,
}

/// A new pseudo-terminal of `size`. Neither side is inherited by a program started meanwhile: both are opened to be
/// closed when a program starts, and only the shell is given its terminal.
pub(crate) fn open(size: TerminalSize) -> io::Result<Pty> {
    // Opened as macOS's and Linux's posix_openpt opens it, and to be closed when a program starts from the start,
    // which posix_openpt does not offer on macOS. Neither side becomes the daemon's own controlling terminal.
    let master = OpenOptions::new().read(true).write(true).custom_flags(libc::O_NOCTTY).open("/dev/ptmx")?;
    let fd = master.as_raw_fd();
    // SAFETY: grantpt and unlockpt take the descriptor of a master this holds.
    if unsafe { libc::grantpt(fd) } == -1 || unsafe { libc::unlockpt(fd) } == -1 {
        return Err(io::Error::last_os_error());
    }
    let terminal = terminal_of(&master)?;
    set_size(&master, size)?;
    // SAFETY: fcntl on a descriptor this holds.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    // SAFETY: as above.
    if flags == -1 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(Pty { master, terminal })
}

/// Gives the terminal of `master` the size `size`, which the kernel tells the programs on it of.
pub(crate) fn set_size(master: &File, size: TerminalSize) -> io::Result<()> {
    let size = libc::winsize { ws_row: size.rows, ws_col: size.cols, ws_xpixel: 0, ws_ypixel: 0 };
    // SAFETY: the request reads a winsize, which lives across the call.
    match unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ, &size) } {
        -1 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// The terminal side of `master`, opened as the master is, and not to become the daemon's controlling terminal.
#[cfg(target_os = "linux")]
fn terminal_of(master: &File) -> io::Result<OwnedFd> {
    use std::os::fd::FromRawFd;
    let flags = libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC;
    // SAFETY: the request opens the terminal side of a master this holds, with the flags given, as a new descriptor.
    match unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCGPTPEER, flags) } {
        -1 => Err(io::Error::last_os_error()),
        // SAFETY: the descriptor was just made, and nothing else owns it.
        terminal => Ok(unsafe { OwnedFd::from_raw_fd(terminal) }),
    }
}

/// The terminal side of `master`, opened as the master is, and not to become the daemon's controlling terminal.
#[cfg(target_os = "macos")]
fn terminal_of(master: &File) -> io::Result<OwnedFd> {
    use std::os::unix::ffi::OsStrExt;
    // macOS writes at most 128 bytes.
    let mut name = [0 as libc::c_char; 128];
    // SAFETY: the request writes at most 128 bytes into the buffer, which lives across the call. It is declared an
    // unsigned int, which ioctl takes as an unsigned long.
    if unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCPTYGNAME as _, name.as_mut_ptr()) } == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the request writes a string that ends in a zero byte within the buffer.
    let name = std::ffi::OsStr::from_bytes(unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) }.to_bytes());
    Ok(OpenOptions::new().read(true).write(true).custom_flags(libc::O_NOCTTY).open(name)?.into())
}

/// A way to wake the thread that waits on a terminal, from anywhere: a pipe it waits on beside the master.
pub(crate) struct Wake {
    reader: File,
    writer: File,
}

impl Wake {
    pub(crate) fn new() -> io::Result<Self> {
        let (reader, writer) = io::pipe()?;
        let (reader, writer) = (File::from(OwnedFd::from(reader)), File::from(OwnedFd::from(writer)));
        for end in [&reader, &writer] {
            // SAFETY: fcntl on a descriptor this holds.
            let flags = unsafe { libc::fcntl(end.as_raw_fd(), libc::F_GETFL) };
            // SAFETY: as above.
            if flags == -1 || unsafe { libc::fcntl(end.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(Self { reader, writer })
    }

    /// Wakes the waiting thread, now or as it next waits. A pipe already full wakes it as surely.
    pub(crate) fn wake(&self) {
        let _ = io::Write::write(&mut &self.writer, &[0]);
    }

    /// Takes every wake given, so that the next wait waits.
    fn drain(&self) {
        let mut taken = [0; 64];
        while matches!(io::Read::read(&mut &self.reader, &mut taken), Ok(1..)) {}
    }
}

/// What a wait found ready.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Ready {
    /// The master can be read, or its terminal has closed, which reading says.
    pub read: bool,
    /// The master can be written.
    pub write: bool,
}

/// Waits until `master` can be read, or written if `writing`, or `wake` is woken; with no master, until `wake` is.
pub(crate) fn wait(master: Option<&File>, writing: bool, wake: &Wake) -> io::Result<Ready> {
    let (master, woken) = (master.map_or(-1, AsRawFd::as_raw_fd), wake.reader.as_raw_fd());
    let ready = wait_on(master, writing && master != -1, woken)?;
    wake.drain();
    Ok(ready)
}

/// macOS's `poll` reports nothing of a terminal, so it waits with `select`, which it does report on. Every descriptor
/// waited on is below `FD_SETSIZE` there unless the daemon holds over a thousand, and then the wait fails. A master of
/// -1 is none.
#[cfg(target_os = "macos")]
fn wait_on(master: libc::c_int, writing: bool, woken: libc::c_int) -> io::Result<Ready> {
    if master.max(woken) >= libc::FD_SETSIZE as libc::c_int {
        return Err(io::Error::other("the daemon holds too many files to wait on a terminal"));
    }
    loop {
        // SAFETY: an all-zero fd_set is an empty one.
        let (mut read, mut write): (libc::fd_set, libc::fd_set) = unsafe { std::mem::zeroed() };
        // SAFETY: both descriptors are below FD_SETSIZE, and the sets live across the calls.
        unsafe {
            libc::FD_SET(woken, &mut read);
            if master != -1 {
                libc::FD_SET(master, &mut read);
            }
            if writing {
                libc::FD_SET(master, &mut write);
            }
        }
        let count = master.max(woken) + 1;
        // SAFETY: the sets live across the call, and no time limit is given.
        let found = unsafe { libc::select(count, &mut read, &mut write, std::ptr::null_mut(), std::ptr::null_mut()) };
        if found == -1 {
            match io::Error::last_os_error() {
                error if error.kind() == io::ErrorKind::Interrupted => continue,
                error => return Err(error),
            }
        }
        if master == -1 {
            return Ok(Ready::default());
        }
        // SAFETY: the sets were filled in by select.
        return Ok(unsafe { Ready { read: libc::FD_ISSET(master, &read), write: libc::FD_ISSET(master, &write) } });
    }
}

/// A master of -1 is none, which `poll` passes over.
#[cfg(not(target_os = "macos"))]
fn wait_on(master: libc::c_int, writing: bool, woken: libc::c_int) -> io::Result<Ready> {
    let events = libc::POLLIN | if writing { libc::POLLOUT } else { 0 };
    let mut waited =
        [libc::pollfd { fd: master, events, revents: 0 }, libc::pollfd { fd: woken, events: libc::POLLIN, revents: 0 }];
    loop {
        // SAFETY: the array lives across the call, and its length is given.
        if unsafe { libc::poll(waited.as_mut_ptr(), waited.len() as libc::nfds_t, -1) } == -1 {
            match io::Error::last_os_error() {
                error if error.kind() == io::ErrorKind::Interrupted => continue,
                error => return Err(error),
            }
        }
        let revents = waited[0].revents;
        // A terminal that closed reports a hangup or an error, which reading the master then says.
        let read = revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0;
        return Ok(Ready { read, write: revents & libc::POLLOUT != 0 });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// What is written to the terminal reaches the master as a terminal echoes it, and the size given is the size
    /// the terminal says it has.
    #[test]
    fn a_pseudo_terminal_carries_what_is_typed_and_has_the_size_given() {
        let size = TerminalSize { cols: 91, rows: 17 };
        let pty = open(size).unwrap();
        let mut terminal = File::from(pty.terminal);

        terminal.write_all(b"hello").unwrap();
        let wake = Wake::new().unwrap();
        assert_eq!(wait(Some(&pty.master), false, &wake).unwrap(), Ready { read: true, write: false });
        let mut read = [0; 16];
        let count = (&pty.master).read(&mut read).unwrap();

        assert_eq!(&read[..count], b"hello");
        // SAFETY: an all-zero winsize is a valid one, which the request fills in.
        let mut given: libc::winsize = unsafe { std::mem::zeroed() };
        // SAFETY: the request writes a winsize, which lives across the call.
        assert_eq!(unsafe { libc::ioctl(terminal.as_raw_fd(), libc::TIOCGWINSZ, &mut given) }, 0);
        assert_eq!((given.ws_col, given.ws_row), (91, 17));
        // SAFETY: fcntl on a descriptor this holds.
        let closed_on_start = |fd| unsafe { libc::fcntl(fd, libc::F_GETFD) } & libc::FD_CLOEXEC != 0;
        assert!(closed_on_start(pty.master.as_raw_fd()) && closed_on_start(terminal.as_raw_fd()));
    }

    /// A wake wakes a wait on a master with nothing to read, and is then taken, so the next wait waits again.
    #[test]
    fn a_wake_ends_a_wait_once() {
        let pty = open(TerminalSize { cols: 80, rows: 24 }).unwrap();
        let wake = Wake::new().unwrap();

        wake.wake();
        wake.wake();

        assert_eq!(wait(Some(&pty.master), false, &wake).unwrap(), Ready::default());
        assert_eq!(wait(Some(&pty.master), true, &wake).unwrap(), Ready { read: false, write: true });
        wake.wake();
        assert_eq!(wait(None, true, &wake).unwrap(), Ready::default());
    }
}
