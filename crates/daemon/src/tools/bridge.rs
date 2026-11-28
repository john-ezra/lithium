//! The bridge, `nullcoded tools`: what a provider's program starts as a tool server, to reach the daemon's tools. It
//! holds no logic of its own: it opens a tools connection to the socket its environment names, with the token there,
//! and then passes every byte between its standard input and output and the connection, unchanged, until either
//! side closes. It reads nothing but those two variables, and says nothing of either.

use super::{SOCKET, TOKEN};
use nullcode_protocol::tools::{ToolsAnswer, ToolsHello};
use nullcode_protocol::{LocalUser, decode, encode};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::process::ExitCode;

/// What the bridge says, its one line on stderr, as it fails.
const UNREACHED: &str = "nullcoded tools: cannot reach the daemon";
const REFUSED: &str = "nullcoded tools: the daemon refused this tool server";

/// Runs the bridge, returning once the connection has ended.
pub fn bridge() -> ExitCode {
    let Some(socket) = std::env::var_os(SOCKET).filter(|socket| !socket.is_empty()) else {
        return failed(UNREACHED);
    };
    // A token that is no token is sent as none, which the daemon refuses as it does any wrong one.
    let token = std::env::var(TOKEN).ok().and_then(|token| token.parse().ok());
    let Ok(stream) = UnixStream::connect(socket).and_then(|stream| own(&stream).map(|()| stream)) else {
        return failed(UNREACHED);
    };
    let Ok(mut reading) = stream.try_clone().map(BufReader::new) else { return failed(UNREACHED) };
    let mut line = String::new();
    // The daemon's hello, which is of the thread protocol, and so not read.
    if !matches!(reading.read_line(&mut line), Ok(read) if read > 0) {
        return failed(UNREACHED);
    }
    if (&stream).write_all(&encode(&ToolsHello::current(token))).is_err() {
        return failed(UNREACHED);
    }
    line.clear();
    let answered = reading.read_line(&mut line).ok().and_then(|_| decode::<ToolsAnswer>(&line).ok());
    if !answered.is_some_and(|answer| answer.accepts()) {
        return failed(REFUSED);
    }
    let writing = stream.try_clone();
    // The program's input, once it ends, ends what the daemon reads, and the daemon then closes the connection.
    std::thread::spawn(move || {
        if let Ok(mut writing) = writing {
            let _ = copy_flushed(&mut io::stdin().lock(), &mut writing);
            let _ = writing.shutdown(Shutdown::Write);
        }
    });
    // What the daemon wrote past its answer is already in the reader's buffer, which the copy reads first.
    let _ = copy_flushed(&mut reading, &mut io::stdout().lock());
    ExitCode::SUCCESS
}

/// Copies `from` to `to` until `from` ends, flushing each time it has read, so that no message waits in `to`. Not
/// `io::copy`, which between a pipe and a socket has the kernel splice them, a call the bridge need not make.
fn copy_flushed(from: &mut impl Read, to: &mut impl Write) -> io::Result<()> {
    let mut buffer = [0; 8192];
    loop {
        let read = from.read(&mut buffer)?;
        if read == 0 {
            return Ok(());
        }
        to.write_all(&buffer[..read])?;
        to.flush()?;
    }
}

fn failed(why: &str) -> ExitCode {
    eprintln!("{why}");
    ExitCode::FAILURE
}

/// Refuses the other end of `stream` unless it is of this user, as every client of the daemon does before it sends
/// anything: what answers at a socket's path is not known to be the daemon until then, and it would read the token.
fn own(stream: &UnixStream) -> io::Result<()> {
    LocalUser::current().check_peer(peer_user(stream.as_raw_fd())?)
}

#[cfg(target_os = "linux")]
fn peer_user(socket: libc::c_int) -> io::Result<u32> {
    let mut credentials = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut length = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the kernel writes at most `length` bytes, the size of `credentials`, and says in `length` how many.
    let got = unsafe {
        libc::getsockopt(socket, libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut credentials).cast(), &mut length)
    };
    if got != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(credentials.uid)
}

#[cfg(not(target_os = "linux"))]
fn peer_user(socket: libc::c_int) -> io::Result<u32> {
    let (mut user, mut group) = (0, 0);
    // SAFETY: getpeereid writes only the two ids it is given.
    if unsafe { libc::getpeereid(socket, &mut user, &mut group) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(user)
}
