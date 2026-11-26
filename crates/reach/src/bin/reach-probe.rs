//! A program that reaches for one thing on purpose, for the observer's own tests to watch it.
//!
//! `reach-probe <act>`, where `<act>` is one of:
//! - `connect <address:port>`: attempts a TCP connection;
//! - `look-up <name>`: looks up a host name;
//! - `read <path>`: reads a file;
//! - `connect-unix <path>`: attempts a connection to a Unix socket;
//! - `in-thread <act>`: does `<act>` on a new thread;
//! - `in-child <act>`: does `<act>` in a new process, this program again.

use std::net::{TcpStream, ToSocketAddrs};
use std::os::unix::net::UnixStream;
use std::process::ExitCode;

fn main() -> ExitCode {
    let act: Vec<String> = std::env::args().skip(1).collect();
    match perform(&act) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("reach-probe: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Does `act`. Whether the thing reached for answers does not matter, only that it was reached for.
fn perform(act: &[String]) -> Result<(), String> {
    match act {
        [verb, address] if verb == "connect" => drop(TcpStream::connect(address)),
        [verb, name] if verb == "look-up" => drop((name.as_str(), 80).to_socket_addrs()),
        [verb, path] if verb == "read" => drop(std::fs::read(path)),
        [verb, path] if verb == "connect-unix" => drop(UnixStream::connect(path)),
        [verb, act @ ..] if verb == "in-thread" => {
            let act = act.to_vec();
            return std::thread::spawn(move || perform(&act)).join().map_err(|_| "the thread panicked")?;
        }
        [verb, act @ ..] if verb == "in-child" => {
            let program = std::env::current_exe().map_err(|error| error.to_string())?;
            let status = std::process::Command::new(program).args(act).status().map_err(|error| error.to_string())?;
            return if status.success() { Ok(()) } else { Err(format!("the child ended with {status}")) };
        }
        _ => return Err(format!("no such act: {act:?}")),
    }
    Ok(())
}
