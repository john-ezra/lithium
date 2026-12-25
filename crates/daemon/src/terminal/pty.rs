//! Linux opens the terminal side through the master, by a request that names no path and so cannot open another
//! terminal than the master's, as a path into another mount of the terminals' filesystem could. macOS lacks it, and
//! opens the terminal side by the name the master gives.

use super::Ready;
use crate::child::group::{Groups, RunningGroup};
use lithium_protocol::{TerminalSize, ThreadId};
pub(crate) use std::fs::File as Master;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

pub(crate) struct Pty {
    pub master: File,
    pub terminal: OwnedFd,
}

/// Neither side is inherited by a program started meanwhile: both are opened close-on-exec, and only the shell is given
/// its terminal.
pub(crate) fn open(size: TerminalSize) -> io::Result<Pty> {
    // Opened as `posix_openpt` opens it, but close-on-exec from the start, which `posix_openpt` does not offer on
    // macOS. Neither side becomes the daemon's controlling terminal.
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

/// The shell is started with the terminal as its standard streams. Only the shell holds the terminal then, and what it
/// starts, so the terminal closes once they have all gone.
pub(crate) fn start(
    pty: Pty,
    groups: &Groups,
    thread: Option<ThreadId>,
    named: &'static str,
    mut command: Command,
) -> io::Result<(Master, RunningGroup)> {
    command
        .stdin(Stdio::from(pty.terminal.try_clone()?))
        .stdout(Stdio::from(pty.terminal.try_clone()?))
        .stderr(Stdio::from(pty.terminal.try_clone()?));
    let shell = groups.start_terminal(thread, named, &mut command)?;
    drop(pty.terminal);
    Ok((pty.master, shell))
}

/// A terminal asks nothing a pseudo-console does.
pub(crate) fn answer(_: &Master, _: &mut Vec<u8>, _: (u16, u16), _: &mut Vec<u8>) {}

pub(crate) fn set_size(master: &File, size: TerminalSize) -> io::Result<()> {
    let size = libc::winsize { ws_row: size.rows, ws_col: size.cols, ws_xpixel: 0, ws_ypixel: 0 };
    // SAFETY: the request reads a winsize, which lives across the call.
    match unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ, &size) } {
        -1 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// Opened as the master is, and never as the daemon's controlling terminal.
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

/// Opened as the master is, and never as the daemon's controlling terminal.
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

pub(crate) struct WakePipe {
    reader: File,
    writer: File,
}

impl WakePipe {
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

    /// A pipe already full wakes it as surely.
    pub(crate) fn wake(&self) {
        let _ = io::Write::write(&mut &self.writer, &[0]);
    }

    fn drain(&self) {
        let mut taken = [0; 64];
        while matches!(io::Read::read(&mut &self.reader, &mut taken), Ok(1..)) {}
    }
}

/// Nothing is ready once `within` has passed; without it, it waits until something is.
pub(crate) fn wait(
    master: Option<&File>,
    writing: bool,
    wake: &WakePipe,
    within: Option<Duration>,
) -> io::Result<Ready> {
    let (master, woken) = (master.map_or(-1, AsRawFd::as_raw_fd), wake.reader.as_raw_fd());
    let ready = wait_on(master, writing && master != -1, woken, within)?;
    wake.drain();
    Ok(ready)
}

/// macOS's `poll` and `kqueue` report nothing of a terminal, so this waits with `select`, as tmux and libuv do there.
/// The `select` the `libc` crate declares refuses any descriptor from `FD_SETSIZE`, 1024, on, and the daemon holds
/// more; this calls the one C compiled with `_DARWIN_UNLIMITED_SELECT` calls, which takes sets as long as the highest
/// descriptor needs. A master of -1 is none.
#[cfg(target_os = "macos")]
fn wait_on(master: libc::c_int, writing: bool, woken: libc::c_int, within: Option<Duration>) -> io::Result<Ready> {
    // SAFETY: each type is the one sys/select.h declares for select, an fd_set * being a pointer to the set's first
    // word, which is how the call reads it.
    unsafe extern "C" {
        /// Each set is a run of 32-bit words, descriptor `fd` being bit `fd % 32` of word `fd / 32`, as macOS's own
        /// `FD_SET` lays out an `fd_set`.
        #[link_name = "select$DARWIN_EXTSN"]
        fn select_unlimited(
            count: libc::c_int,
            read: *mut u32,
            write: *mut u32,
            error: *mut u32,
            timeout: *mut libc::timeval,
        ) -> libc::c_int;
    }
    let count = master.max(woken) + 1;
    let set = |fds: &[libc::c_int]| {
        let mut set = vec![0u32; (count as usize).div_ceil(32)];
        fds.iter().filter(|&&fd| fd != -1).for_each(|&fd| set[fd as usize / 32] |= 1 << (fd % 32));
        set
    };
    let has = |set: &[u32], fd: libc::c_int| fd != -1 && set[fd as usize / 32] & (1 << (fd % 32)) != 0;
    loop {
        let (mut read, mut write) = (set(&[woken, master]), set(&[if writing { master } else { -1 }]));
        let mut limit = within.map(|within| libc::timeval {
            tv_sec: within.as_secs().try_into().unwrap_or(libc::time_t::MAX),
            tv_usec: within.subsec_micros().try_into().expect("a microsecond count under a second"),
        });
        let limit = limit.as_mut().map_or(std::ptr::null_mut(), std::ptr::from_mut);
        // SAFETY: each set holds a bit for every descriptor below count, and both live across the call, as does the
        // time limit where there is one.
        let found =
            unsafe { select_unlimited(count, read.as_mut_ptr(), write.as_mut_ptr(), std::ptr::null_mut(), limit) };
        if found == -1 {
            match io::Error::last_os_error() {
                error if error.kind() == io::ErrorKind::Interrupted => continue,
                error => return Err(error),
            }
        }
        return Ok(Ready { read: has(&read, master), write: has(&write, master) });
    }
}

/// A master of -1 is none, which `poll` passes over.
#[cfg(not(target_os = "macos"))]
fn wait_on(master: libc::c_int, writing: bool, woken: libc::c_int, within: Option<Duration>) -> io::Result<Ready> {
    // Rounded up, so that a wait for less than a millisecond is not one for none, which would spin.
    let limit = within
        .map_or(-1, |within| libc::c_int::try_from(within.as_micros().div_ceil(1000)).unwrap_or(libc::c_int::MAX));
    let events = libc::POLLIN | if writing { libc::POLLOUT } else { 0 };
    let mut waited =
        [libc::pollfd { fd: master, events, revents: 0 }, libc::pollfd { fd: woken, events: libc::POLLIN, revents: 0 }];
    loop {
        // SAFETY: the array lives across the call, and its length is given.
        if unsafe { libc::poll(waited.as_mut_ptr(), waited.len() as libc::nfds_t, limit) } == -1 {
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

    #[test]
    fn a_pseudo_terminal_carries_what_is_typed_and_has_the_size_given() {
        let size = TerminalSize { cols: 91, rows: 17 };
        let pty = open(size).unwrap();
        let mut terminal = File::from(pty.terminal);

        terminal.write_all(b"hello").unwrap();
        let wake = WakePipe::new().unwrap();
        assert_eq!(wait(Some(&pty.master), false, &wake, None).unwrap(), Ready { read: true, write: false });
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

    #[test]
    fn a_wake_ends_a_wait_once() {
        let pty = open(TerminalSize { cols: 80, rows: 24 }).unwrap();
        let wake = WakePipe::new().unwrap();

        wake.wake();
        wake.wake();

        assert_eq!(wait(Some(&pty.master), false, &wake, None).unwrap(), Ready::default());
        assert_eq!(wait(Some(&pty.master), true, &wake, None).unwrap(), Ready { read: false, write: true });
        wake.wake();
        assert_eq!(wait(None, true, &wake, None).unwrap(), Ready::default());
    }

    #[test]
    fn a_wait_reports_on_descriptors_numbered_past_a_thousand() {
        const PAST: libc::c_int = 1500;
        let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: both calls only read and raise this process's own limit, to a value valid for it.
        unsafe {
            assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit), 0, "{}", io::Error::last_os_error());
            limit.rlim_cur = limit.rlim_cur.max(2 * PAST as libc::rlim_t).min(limit.rlim_max);
            assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &limit), 0, "{}", io::Error::last_os_error());
        }
        let past = |file: File| {
            use std::os::fd::FromRawFd;
            // SAFETY: fcntl copies a descriptor this holds to a new one, numbered PAST or above, which nothing else
            // owns.
            match unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD_CLOEXEC, PAST) } {
                -1 => panic!("{}", io::Error::last_os_error()),
                fd => unsafe { File::from_raw_fd(fd) },
            }
        };
        let pty = open(TerminalSize { cols: 80, rows: 24 }).unwrap();
        let mut terminal = File::from(pty.terminal);
        let (master, wake) = (past(pty.master), WakePipe::new().unwrap());
        let wake = WakePipe { reader: past(wake.reader), writer: past(wake.writer) };

        assert_eq!(wait(Some(&master), true, &wake, None).unwrap(), Ready { read: false, write: true });
        terminal.write_all(b"hello").unwrap();
        assert_eq!(wait(Some(&master), false, &wake, None).unwrap(), Ready { read: true, write: false });
        let mut read = [0; 16];
        let count = (&master).read(&mut read).unwrap();
        assert_eq!(&read[..count], b"hello");
        wake.wake();
        assert_eq!(wait(Some(&master), false, &wake, None).unwrap(), Ready::default());
    }
}
