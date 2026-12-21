//! `reach-probe connect <address:port>` attempts a TCP connection, and `reach-probe read <path>` reads a file, on
//! purpose, for the check's own tests to see it fail the check. Whether the thing reached for answers does not matter.

use std::process::ExitCode;

fn main() -> ExitCode {
    let act: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(target_os = "linux")]
    if act == ["ring"] {
        // Invalid parameters cannot create a ring. The observer must report the call as unavailable to libuv.
        // SAFETY: the kernel rejects a null parameter pointer without reading any user memory.
        let result = unsafe { libc::syscall(libc::SYS_io_uring_setup, 0u32, std::ptr::null::<libc::c_void>()) };
        return if result == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ENOSYS) {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    match <[String; 2]>::try_from(act) {
        Ok([verb, address]) if verb == "connect" => drop(std::net::TcpStream::connect(address)),
        Ok([verb, path]) if verb == "read" => drop(std::fs::read(path)),
        act => {
            eprintln!("reach-probe: no such act: {act:?}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
