use std::ffi::{CStr, OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use tokio::process::Command;

/// Where nothing else names a shell.
pub(super) const LAST_RESORT: &str = "/bin/sh";

/// A name that begins with a dash makes a login shell, by convention, which reads the user's own start-up files.
pub(super) fn login<'a>(command: &'a mut Command, shell: &Path) -> &'a mut Command {
    let mut login = OsString::from("-");
    login.push(shell.file_name().unwrap_or(OsStr::new("sh")));
    command.arg0(login)
}

/// Has `shell` run `script`, as a login shell.
pub(crate) fn runs<'a>(command: &'a mut Command, shell: &Path, script: &str) -> &'a mut Command {
    login(command, shell).arg("-c").arg(script)
}

pub(super) fn account_shell() -> Option<PathBuf> {
    // SAFETY: sysconf takes an integer and touches no memory.
    let suggested = unsafe { libc::sysconf(libc::_SC_GETPW_R_SIZE_MAX) };
    let mut room = usize::try_from(suggested).unwrap_or(4096).max(1024);
    loop {
        let mut buffer = vec![0 as libc::c_char; room];
        // SAFETY: an all-zero passwd is a valid one, which getpwuid_r fills in.
        let mut record: libc::passwd = unsafe { std::mem::zeroed() };
        let mut found = std::ptr::null_mut();
        // SAFETY: the record, buffer, and result live across the call, which writes at most `room` bytes into the
        // buffer; getuid touches no memory.
        let failed =
            unsafe { libc::getpwuid_r(libc::getuid(), &mut record, buffer.as_mut_ptr(), buffer.len(), &mut found) };
        if failed == libc::ERANGE && room < 1 << 20 {
            room *= 4;
            continue;
        }
        if failed != 0 || found.is_null() || record.pw_shell.is_null() {
            return None;
        }
        // SAFETY: getpwuid_r points pw_shell at a string in the buffer, which ends in a zero byte, while the buffer
        // lives.
        let shell = unsafe { CStr::from_ptr(record.pw_shell) };
        return Some(PathBuf::from(OsStr::from_bytes(shell.to_bytes())));
    }
}
