//! Windows gives a console program a window, and closing it ends the program. The Task Scheduler starts this one, which
//! has none, to run the daemon with no window.
#![cfg_attr(windows, windows_subsystem = "windows")]

/// Runs `<program> --login` with each `NAME=value` after the log set, its output added to the log, in a job named for
/// the log that ends it as this program ends, and runs it again five seconds after each time it ends.
#[cfg(windows)]
fn main() -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, SetStdHandle};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
        TerminateJobObject,
    };
    use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, GetCurrentProcess};

    let mut args = std::env::args_os().skip(1);
    let (program, logged) =
        (args.next().unwrap_or_default(), std::path::PathBuf::from(args.next().unwrap_or_default()));
    let settings: Vec<String> = args.map(|setting| setting.to_string_lossy().into_owned()).collect();
    let name = logged.file_stem().unwrap_or_default();
    let named: Vec<u16> =
        std::ffi::OsStr::new(r"Local\lithiumdw ").encode_wide().chain(name.encode_wide()).chain([0]).collect();
    let log = std::fs::OpenOptions::new().create(true).append(true).open(&logged)?;
    // SAFETY: the log is open until this program ends, and so takes what goes wrong.
    unsafe { SetStdHandle(STD_ERROR_HANDLE, log.as_raw_handle()) };
    // The Task Scheduler starts this program as it stops the one before, whose daemon may hold the pipe for a moment
    // yet, so whatever is left in the job of the same name is ended, until the system has let that job go.
    let job = loop {
        // SAFETY: no attributes are given, the name ends in a NUL, and the handle is closed below or kept open until
        // this program ends.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), named.as_ptr()) };
        if job.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: the call takes nothing.
        if unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
            break job;
        }
        // SAFETY: the job is open, and closed once.
        unsafe {
            TerminateJobObject(job, 1);
            CloseHandle(job);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    // The task's file is beside the log. A task run without it deletes itself, once its daemon has ended.
    if !logged.with_extension("xml").exists() {
        let deleted = Command::new("schtasks")
            .args(["/Delete", "/F", "/TN"])
            .arg(name)
            .creation_flags(CREATE_NO_WINDOW)
            .status()?;
        std::process::exit(deleted.code().unwrap_or(1));
    }
    // SAFETY: an all-zero limit is a valid one.
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: the limits live across the call, which reads their size of them, and this process is the caller.
    let held = unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        ) != 0
            && AssignProcessToJobObject(job, GetCurrentProcess()) != 0
    };
    if !held {
        return Err(std::io::Error::last_os_error());
    }
    // The Task Scheduler starts a task again only when it fails to start, not when its program ends.
    loop {
        Command::new(&program)
            .arg("--login")
            .envs(settings.iter().filter_map(|setting| setting.split_once('=')))
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log.try_clone()?)
            .creation_flags(CREATE_NO_WINDOW)
            .status()?;
        std::thread::sleep(std::time::Duration::from_secs(5));
    }
}

#[cfg(not(windows))]
fn main() {}
