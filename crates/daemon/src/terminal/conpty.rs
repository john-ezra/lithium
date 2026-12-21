//! Windows gives a terminal as a pseudo-console, written and read through two pipes, on which the shell is started.
//! The pipes close before the console, which may otherwise wait for its last output to be read.

use super::{Ready, Screen};
use crate::child::group::{Groups, RunningGroup};
use lithium_protocol::{TerminalSize, ThreadId};
use std::cell::Cell;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};
use tokio::process::Command;
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Console::{
    COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, PSEUDOCONSOLE_INHERIT_CURSOR, ResizePseudoConsole,
};
use windows_sys::Win32::System::Pipes::{CreatePipe, PeekNamedPipe};
use windows_sys::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateEventW, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
    PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW, SetEvent, UpdateProcThreadAttribute,
    WaitForSingleObject,
};

/// A pipe tells nothing of what it holds, so it is looked at this often.
const LOOKED_AT_EVERY: Duration = Duration::from_millis(10);

pub(crate) struct Pty {
    pub master: Master,
}

pub(crate) struct Master {
    output: File,
    input: File,
    console: Console,
    /// Whether the console has been told where the cursor is.
    cursor_told: Cell<bool>,
}

/// Closing it ends whatever still runs on it.
struct Console(HPCON);

impl Drop for Console {
    fn drop(&mut self) {
        // SAFETY: the console is open, and closed once.
        unsafe { ClosePseudoConsole(self.0) };
    }
}

pub(crate) fn open(size: TerminalSize) -> io::Result<Pty> {
    let (console_reads, input) = pipe()?;
    let (output, console_writes) = pipe()?;
    let mut console = 0;
    // A console that inherits the cursor asks where it is rather than clearing the screen, so the history taken up
    // stays. SAFETY: both handles are open across the call, which takes copies of its own, and writes only the console.
    let made = unsafe {
        let (reads, writes) = (console_reads.as_raw_handle(), console_writes.as_raw_handle());
        CreatePseudoConsole(coord(size), reads, writes, PSEUDOCONSOLE_INHERIT_CURSOR, &mut console)
    };
    if made < 0 {
        return Err(io::Error::from_raw_os_error(made));
    }
    let console = Console(console);
    Ok(Pty { master: Master { output: output.into(), input: input.into(), console, cursor_told: Cell::new(false) } })
}

/// The shell is started on the console, which alone gives it standard streams.
pub(crate) fn start(
    pty: Pty,
    groups: &Groups,
    thread: ThreadId,
    command: Command,
) -> io::Result<(Master, RunningGroup)> {
    let shell = groups.start_terminal(thread, "a terminal's shell", || pty.master.spawn(command))?;
    Ok((pty.master, shell))
}

/// What a console that inherits the cursor asks before it draws anything.
const CURSOR_ASKED: &[u8] = b"\x1b[6n";

/// Answers that question from `screen` and takes it out of `bytes`, once it has come.
pub(crate) fn answer(master: &Master, bytes: &mut Vec<u8>, screen: &Screen, typed: &mut Vec<u8>) {
    if master.cursor_told.get() {
        return;
    }
    let Some(at) = bytes.windows(CURSOR_ASKED.len()).position(|bytes| bytes == CURSOR_ASKED) else { return };
    bytes.drain(at..at + CURSOR_ASKED.len());
    let (row, col) = screen.cursor();
    typed.splice(0..0, format!("\x1b[{};{}R", row + 1, col + 1).into_bytes());
    master.cursor_told.set(true);
}

fn pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let (mut read, mut write) = (null_mut(), null_mut());
    // SAFETY: the call writes only the two handles, which are owned from here on.
    if unsafe { CreatePipe(&mut read, &mut write, null(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both were just made, and nothing else owns them.
    Ok(unsafe { (OwnedHandle::from_raw_handle(read), OwnedHandle::from_raw_handle(write)) })
}

fn coord(size: TerminalSize) -> COORD {
    let fitted = |count: u16| i16::try_from(count).unwrap_or(i16::MAX);
    COORD { X: fitted(size.cols), Y: fitted(size.rows) }
}

pub(crate) fn set_size(master: &Master, size: TerminalSize) -> io::Result<()> {
    // SAFETY: the console is open while the master is.
    match unsafe { ResizePseudoConsole(master.console.0, coord(size)) } {
        0.. => Ok(()),
        failed => Err(io::Error::from_raw_os_error(failed)),
    }
}

impl Master {
    /// `None` once the pipe cannot say, as once the console has closed.
    fn waiting(&self) -> Option<usize> {
        let mut waiting = 0;
        // SAFETY: the pipe is open while the master is, and the call writes only the count.
        let peeked =
            unsafe { PeekNamedPipe(self.output.as_raw_handle(), null_mut(), 0, null_mut(), &mut waiting, null_mut()) };
        (peeked != 0).then_some(waiting as usize)
    }

    /// Started as `command` says, on the console, which alone gives it standard streams.
    pub(crate) fn spawn(&self, command: Command) -> io::Result<OwnedHandle> {
        let command = command.as_std();
        let mut line = Vec::new();
        std::iter::once(command.get_program()).chain(command.get_args()).for_each(|arg| quoted(arg, &mut line));
        line.push(0);
        let mut environment: Vec<u16> = command
            .get_envs()
            .filter_map(|(name, value)| Some([name, OsStr::new("="), value?]))
            .flat_map(|parts| parts.into_iter().flat_map(OsStrExt::encode_wide).chain([0]))
            .collect();
        environment.push(0);
        let folder: Option<Vec<u16>> =
            command.get_current_dir().map(|folder| folder.as_os_str().encode_wide().chain([0]).collect());
        let mut room = 0;
        // SAFETY: asked for no list, the call writes only the room one needs, and fails.
        unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut room) };
        let mut list = vec![0usize; room.div_ceil(size_of::<usize>())];
        let list = list.as_mut_ptr().cast();
        // SAFETY: the list has the room asked for, and lives across both calls. The console is open, and passed by its
        // value, as the attribute takes it.
        let listed = unsafe {
            InitializeProcThreadAttributeList(list, 1, 0, &mut room) != 0
                && UpdateProcThreadAttribute(
                    list,
                    0,
                    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                    self.console.0 as *const _,
                    size_of::<HPCON>(),
                    null_mut(),
                    null(),
                ) != 0
        };
        if !listed {
            return Err(io::Error::last_os_error());
        }
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        // None, so that the shell takes the console's rather than the daemon's, which a service gives a log.
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
        startup.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
        startup.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
        startup.lpAttributeList = list;
        let mut started = PROCESS_INFORMATION::default();
        // SAFETY: each string ends in a zero, the environment in two, and they, the startup, and the list live across
        // the call, which writes only what it started.
        let made = unsafe {
            CreateProcessW(
                null(),
                line.as_mut_ptr(),
                null(),
                null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                environment.as_ptr().cast(),
                folder.as_ref().map_or(null(), |folder| folder.as_ptr()),
                &startup.StartupInfo,
                &mut started,
            ) != 0
        };
        let failed = io::Error::last_os_error();
        // SAFETY: the list was made above, and is deleted once.
        unsafe { DeleteProcThreadAttributeList(list) };
        if !made {
            return Err(failed);
        }
        // SAFETY: both handles were just made, the thread's is closed once, and nothing else owns the process's.
        unsafe {
            CloseHandle(started.hThread);
            Ok(OwnedHandle::from_raw_handle(started.hProcess))
        }
    }
}

/// As the C runtime splits a command line, so as PowerShell reads it.
fn quoted(arg: &OsStr, line: &mut Vec<u16>) {
    let [space, tab, quote, backslash] = (*b" \t\"\\").map(u16::from);
    let arg: Vec<u16> = arg.encode_wide().collect();
    if !line.is_empty() {
        line.push(space);
    }
    if !arg.is_empty() && !arg.iter().any(|unit| [space, tab, quote].contains(unit)) {
        line.extend(arg);
        return;
    }
    line.push(quote);
    let mut backslashes = 0;
    for unit in arg {
        match unit {
            _ if unit == backslash => backslashes += 1,
            _ if unit == quote => {
                line.extend(std::iter::repeat_n(backslash, backslashes + 1));
                backslashes = 0;
            }
            _ => backslashes = 0,
        }
        line.push(unit);
    }
    line.extend(std::iter::repeat_n(backslash, backslashes));
    line.push(quote);
}

/// Takes only what is waiting, as a read of a master opened not to wait does elsewhere.
impl Read for &Master {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self.waiting() {
            Some(0) => Err(io::ErrorKind::WouldBlock.into()),
            Some(waiting) => {
                let room = waiting.min(buffer.len());
                (&self.output).read(&mut buffer[..room])
            }
            None => (&self.output).read(buffer),
        }
    }
}

impl Write for &Master {
    fn write(&mut self, typed: &[u8]) -> io::Result<usize> {
        (&self.input).write(typed)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// An event on Windows, set until a wait takes it.
pub(crate) struct WakePipe(OwnedHandle);

impl WakePipe {
    pub(crate) fn new() -> io::Result<Self> {
        // SAFETY: an event with no attributes and no name, reset as a wait takes it, and unset.
        let event = unsafe { CreateEventW(null(), 0, 0, null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the handle was just made, and nothing else owns it.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(event) }))
    }

    pub(crate) fn wake(&self) {
        // SAFETY: the event is open while the wake is.
        unsafe { SetEvent(self.0.as_raw_handle()) };
    }
}

/// Nothing is ready once `within` has passed; without it, it waits until something is. The console's pipe is always
/// ready for writing.
pub(crate) fn wait(
    master: Option<&Master>,
    writing: bool,
    wake: &WakePipe,
    within: Option<Duration>,
) -> io::Result<Ready> {
    let (until, write) = (within.map(|within| Instant::now() + within), writing && master.is_some());
    loop {
        let read = master.is_some_and(|master| master.waiting() != Some(0));
        let left = until.map_or(LOOKED_AT_EVERY, |until| until.saturating_duration_since(Instant::now()));
        if read || write || left.is_zero() {
            return Ok(Ready { read, write });
        }
        // Rounded up, so that a wait for less than a millisecond is not one for none, which would spin.
        let left = left.min(LOOKED_AT_EVERY).as_micros().div_ceil(1000) as u32;
        // SAFETY: the event is open while the wake is.
        match unsafe { WaitForSingleObject(wake.0.as_raw_handle(), left) } {
            WAIT_OBJECT_0 => return Ok(Ready::default()),
            WAIT_TIMEOUT => {}
            _ => return Err(io::Error::last_os_error()),
        }
    }
}
