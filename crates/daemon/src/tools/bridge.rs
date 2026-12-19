//! The bridge holds no logic of its own: it passes every byte between its standard input and output and the connection,
//! unchanged. It reads nothing but [`SOCKET`] and [`TOKEN`], and says nothing of either.

use super::{SOCKET, TOKEN};
use lithium_protocol::tools::{ToolsAnswer, ToolsHello};
use lithium_protocol::{decode, encode};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::process::ExitCode;

const UNREACHED: &str = "lithiumd tools: cannot reach the daemon";
const REFUSED: &str = "lithiumd tools: the daemon refused this tool server";

pub fn bridge() -> ExitCode {
    let Some(socket) = std::env::var_os(SOCKET).filter(|socket| !socket.is_empty()) else {
        return failed(UNREACHED);
    };
    // A token that is no token is sent as none, which the daemon refuses as it does any wrong one.
    let token = std::env::var(TOKEN).ok().and_then(|token| token.parse().ok());
    let Ok(stream) = lithium_local::connect_bridge(socket.as_ref()) else {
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

/// Flushes after each read, so that no message waits in `to`. Not `io::copy`, which between a pipe and a socket has the
/// kernel splice them, a call the bridge need not make.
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
