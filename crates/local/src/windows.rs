//! The daemon serves a named pipe, which only the user's account may open, and the user is told by a SID, as
//! `S-1-5-21-…`.

use std::io;
use std::os::windows::io::RawHandle;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::time::Duration;
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions};
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_PIPE_BUSY, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
    SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, OWNER_SECURITY_INFORMATION, PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

pub use std::os::windows::io::AsRawHandle as Connection;

pub type Reader = tokio::io::ReadHalf<NamedPipeClient>;
pub type Writer = tokio::io::WriteHalf<NamedPipeClient>;

pub type UserId = String;

/// Every instance of a pipe is taken until the daemon makes the next one, which it does as it accepts.
const BUSY_TRIES: u32 = 500;

pub struct LocalSocket {
    next: tokio::sync::Mutex<NamedPipeServer>,
    path: PathBuf,
}

impl LocalSocket {
    /// A pipe another daemon still serves at `path` is an `AddrInUse` error. Must be called inside a Tokio runtime.
    pub fn bind(path: &Path) -> io::Result<Self> {
        let first = pipe(path, true).map_err(|error| match error.kind() {
            io::ErrorKind::PermissionDenied => io::Error::new(io::ErrorKind::AddrInUse, "in use by another daemon"),
            _ => error,
        })?;
        Ok(Self { next: tokio::sync::Mutex::new(first), path: path.to_owned() })
    }

    /// No other account may open the pipe, so whoever connects is accepted.
    pub async fn accept(&self) -> io::Result<NamedPipeServer> {
        let mut next = self.next.lock().await;
        next.connect().await?;
        Ok(std::mem::replace(&mut *next, pipe(&self.path, false)?))
    }
}

/// Owned by this account, which alone may open it, even where the daemon runs elevated.
pub fn pipe(path: &Path, first: bool) -> io::Result<NamedPipeServer> {
    let user = current_user();
    let sddl: Vec<u16> = format!("O:{user}D:P(A;;GA;;;{user})").encode_utf16().chain([0]).collect();
    let mut descriptor = null_mut();
    // SAFETY: the string ends in a zero, and the descriptor is written only on success.
    let made = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    };
    if made == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let mut options = ServerOptions::new();
    options.first_pipe_instance(first).reject_remote_clients(true);
    // SAFETY: the attributes and their descriptor outlive the call, which copies them into the pipe.
    let created = unsafe { options.create_with_security_attributes_raw(path, (&raw mut attributes).cast()) };
    // SAFETY: the descriptor came from the conversion above and is freed once.
    unsafe { LocalFree(descriptor) };
    created
}

/// Who answers is the caller's to check, with [`crate::LocalUser::of_peer`], before it sends anything.
pub async fn connect(path: &Path) -> io::Result<NamedPipeClient> {
    let mut tries = 0;
    loop {
        match ClientOptions::new().open(path) {
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) && tries < BUSY_TRIES => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            opened => return opened,
        }
    }
}

pub async fn connect_bridge(path: &Path) -> io::Result<NamedPipeClient> {
    super::checked(connect(path).await?)
}

pub fn split(pipe: NamedPipeClient) -> (Reader, Writer) {
    tokio::io::split(pipe)
}

pub(crate) fn usual_socket_path() -> PathBuf {
    PathBuf::from(format!(r"\\.\pipe\lithium-{}", current_user()))
}

pub(crate) fn current_user() -> UserId {
    let mut token: HANDLE = null_mut();
    // SAFETY: the current process's pseudo-handle needs no closing, and the token is written only on success.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        panic!("a process can read its own token: {}", io::Error::last_os_error());
    }
    let mut length = 0;
    // SAFETY: given no buffer, it writes only the length it needs.
    unsafe { GetTokenInformation(token, TokenUser, null_mut(), 0, &mut length) };
    let mut buffer = vec![0u64; (length as usize).div_ceil(8)];
    // SAFETY: the buffer holds `length` bytes, aligned for a TOKEN_USER.
    let read = unsafe { GetTokenInformation(token, TokenUser, buffer.as_mut_ptr().cast(), length, &mut length) };
    let failed = io::Error::last_os_error();
    // SAFETY: the token was opened above and is closed once.
    unsafe { CloseHandle(token) };
    assert!(read != 0, "a process can read its own token: {failed}");
    // SAFETY: the buffer begins with the TOKEN_USER just read, whose SID points into the buffer.
    text(unsafe { (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid }).expect("a process's own SID can be written")
}

/// Whoever made the pipe, which for a client is whoever serves it.
pub(crate) fn peer_user(connection: &impl Connection) -> io::Result<UserId> {
    let handle: RawHandle = connection.as_raw_handle();
    let (mut owner, mut descriptor) = (null_mut(), null_mut());
    // SAFETY: the owner points into the descriptor, which is freed once the owner is read.
    let failed = unsafe {
        GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        )
    };
    if failed != 0 {
        return Err(io::Error::from_raw_os_error(failed as i32));
    }
    let owner = text(owner);
    // SAFETY: the descriptor came from GetSecurityInfo and is freed once.
    unsafe { LocalFree(descriptor) };
    owner
}

fn text(sid: PSID) -> io::Result<String> {
    let mut wide = null_mut();
    // SAFETY: the string is written only on success.
    if unsafe { ConvertSidToStringSidW(sid, &mut wide) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the string ends at its first zero, and is freed once read.
    let text = unsafe {
        let length = (0..).take_while(|&at| *wide.add(at) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(wide, length))
    };
    // SAFETY: the string came from ConvertSidToStringSidW and is freed once.
    unsafe { LocalFree(wide.cast()) };
    Ok(text)
}
