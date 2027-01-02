//! A group is a job object, which holds every process its leader starts. Windows has nothing to ask a group by, so a
//! group is killed at once. The job is held with the group's program and closed with it, which ends whatever is still
//! in it.

use super::{Ends, Entry, Group, Groups, RunningGroup, Stage, read_into};
use lithium_protocol::ThreadId;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::os::windows::process::ExitStatusExt;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tokio::io::AsyncRead;
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::process::{ChildStderr, ChildStdin, ChildStdout, Command};
use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessId, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};

pub(crate) type RawPid = u32;

/// Its pipes are read by the runtime, which leaves none of what is waiting to be taken without it.
pub(crate) trait Pipe {}
impl<T> Pipe for T {}

/// With the group killed, its pipes close, unless something outlived it, so they are read for no longer than this.
const DRAINED_WITHIN: Duration = Duration::from_millis(100);

/// The leader and its job, good only while the group is in the table, as the job is closed with the group's program.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Handle {
    leader: RawPid,
    job: usize,
}

/// A terminal's shell is started on its console by a call Tokio does not make, so it is held by its handle. The job
/// goes with the program, so that whatever is still in it ends as the program is let go.
pub(super) struct Child {
    pub(super) stdin: Option<ChildStdin>,
    pub(super) stdout: Option<ChildStdout>,
    pub(super) stderr: Option<ChildStderr>,
    process: Process,
    _job: OwnedHandle,
}

enum Process {
    Tokio(Box<tokio::process::Child>),
    Console(OwnedHandle),
}

impl Child {
    pub(super) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        let process = match &mut self.process {
            Process::Tokio(child) => return child.try_wait(),
            Process::Console(process) => process.as_raw_handle(),
        };
        let mut code = 0;
        // SAFETY: the handle is open while it is held, and the call writes only the code.
        match unsafe { WaitForSingleObject(process, 0) == WAIT_OBJECT_0 && GetExitCodeProcess(process, &mut code) != 0 }
        {
            true => Ok(Some(ExitStatus::from_raw(code))),
            false => Ok(None),
        }
    }
}

/// Windows puts the program in its group once it has started.
pub(super) fn grouped(command: &mut Command) -> &mut Command {
    command
}

/// A job holds a terminal's session as it holds any group.
pub(super) fn in_session(command: &mut Command) -> &mut Command {
    command
}

/// Takes a program just started as the leader of a job of its own.
pub(super) fn adopted(mut child: tokio::process::Child) -> io::Result<(Child, Handle)> {
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let process = child.raw_handle().ok_or_else(|| io::Error::other("the program was reaped as it started"))?;
    held(Process::Tokio(Box::new(child)), process, (stdin, stdout, stderr))
}

/// Closing the job ends whatever is still in it.
fn held(
    process: Process,
    raw: RawHandle,
    (stdin, stdout, stderr): (Option<ChildStdin>, Option<ChildStdout>, Option<ChildStderr>),
) -> io::Result<(Child, Handle)> {
    // SAFETY: the handle is open while the process is held.
    let leader = unsafe { GetProcessId(raw) };
    // SAFETY: no attributes and no name are given, and the handle is owned from here on.
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the handle was just made and nothing else owns it.
    let job = unsafe { OwnedHandle::from_raw_handle(job) };
    // SAFETY: an all-zero limit is a valid one.
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let size = size_of_val(&limits) as u32;
    // SAFETY: the limits live across the call, which reads `size` bytes of them.
    let assigned = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size,
        ) != 0
            && AssignProcessToJobObject(job.as_raw_handle(), raw) != 0
    };
    if leader == 0 || !assigned {
        return Err(io::Error::last_os_error());
    }
    let handle = Handle { leader, job: job.as_raw_handle() as usize };
    Ok((Child { stdin, stdout, stderr, process, _job: job }, handle))
}

impl Groups {
    /// `start` starts the shell on its console, which Tokio cannot.
    pub(crate) fn start_terminal(
        &self,
        thread: Option<ThreadId>,
        named: &'static str,
        start: impl FnOnce() -> io::Result<OwnedHandle>,
    ) -> io::Result<RunningGroup> {
        let mut state = self.lock();
        if state.stopping {
            return Err(io::Error::other("the daemon is stopping"));
        }
        let process = start()?;
        let raw = process.as_raw_handle();
        let (child, handle) = held(Process::Console(process), raw, (None, None, None))?;
        let ends = Ends::Session;
        let entry = state.insert(Group { handle, thread, named, stage: Stage::Running, ends });
        Ok(RunningGroup { groups: self.clone(), entry, handle, child: Some(child) })
    }

    /// Windows has nothing to ask a group by.
    pub(super) fn ask(&self, _: Entry, _: Ends) -> bool {
        false
    }

    /// Says whether the group was in the table.
    pub(super) fn kill(&self, entry: Entry) -> bool {
        let state = self.lock();
        let Some(group) = state.groups.get(&entry) else { return false };
        // SAFETY: while the group is in the table its program is held, and so is its job.
        unsafe { TerminateJobObject(group.handle.job(), 1) };
        true
    }
}

impl Handle {
    pub(super) fn pid(self) -> RawPid {
        self.leader
    }

    fn job(self) -> RawHandle {
        self.job as RawHandle
    }

    /// Not counting the leader. `None` if the system cannot tell.
    pub(super) fn others(self, _: Ends) -> Option<bool> {
        // SAFETY: an all-zero count is a valid one.
        let mut counted: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        let size = size_of_val(&counted) as u32;
        // SAFETY: the count lives across the call, which writes no more than `size` bytes of it.
        let read = unsafe {
            QueryInformationJobObject(
                self.job(),
                JobObjectBasicAccountingInformation,
                (&raw mut counted).cast(),
                size,
                std::ptr::null_mut(),
            )
        };
        (read != 0).then(|| counted.ActiveProcesses > u32::from(!exited(self.leader)))
    }
}

/// Windows tells of no exit, so it is looked for.
pub(crate) struct Exits;

impl Exits {
    pub(crate) fn new() -> io::Result<Self> {
        Ok(Self)
    }

    pub(crate) async fn of(&mut self, pid: RawPid) {
        while !exited(pid) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// Both of a program's outputs go to the first end, and are read from the second, a pipe only this user may open.
pub(crate) async fn output_pipe() -> io::Result<(std::fs::File, NamedPipeServer)> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = format!(r"\\.\pipe\lithium-output-{}-{next}", std::process::id());
    let reader = lithium_local::pipe(path.as_ref(), true)?;
    let writer = std::fs::OpenOptions::new().write(true).open(&path)?;
    reader.connect().await?;
    Ok((writer, reader))
}

/// Windows ends no program by a signal.
pub(crate) fn ending_signal(_: ExitStatus) -> Option<i32> {
    None
}

/// Gives `take` what the pipe holds, until it says to read no further.
pub(crate) async fn take_waiting(
    pipe: &mut (impl AsyncRead + Pipe + Unpin),
    take: impl FnMut(&[u8]) -> bool,
) -> io::Result<()> {
    tokio::time::timeout(DRAINED_WITHIN, read_into(pipe, take)).await.unwrap_or(Ok(()))
}

/// `pid` must be the daemon's child. Leaves it to be reaped.
pub(crate) fn exited(pid: RawPid) -> bool {
    // SAFETY: OpenProcess takes integers, and the handle it returns is closed below.
    let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if process.is_null() {
        return true;
    }
    // SAFETY: the handle is open, and closed once.
    unsafe {
        let exited = WaitForSingleObject(process, 0) == WAIT_OBJECT_0;
        CloseHandle(process);
        exited
    }
}
