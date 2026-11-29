//! Where the daemon keeps what it keeps, as the program itself is run.

use lithium_testing::TestFolder;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long the daemon is given to stop before the test takes it as running, so that the test ends: far beyond what
/// a loaded machine takes to start a program that stops at once.
const HUNG: Duration = Duration::from_secs(120);

/// `LITHIUM_STATE_DIR` kept a run off the user's own state before everything went under Lithium's home, and is no
/// longer read. A daemon given it and no home of its own stops, failing, and makes nothing in the home directory,
/// where it would otherwise keep everything.
#[test]
fn a_daemon_given_the_setting_for_the_state_directory_stops_and_makes_nothing_in_the_home_directory() {
    const SOCKET: &str = "lithiumd.sock";
    let folder = TestFolder::new("lithiumd-home-test", "/".len() + SOCKET.len());
    let home = folder.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let mut daemon = Command::new(env!("CARGO_BIN_EXE_lithiumd"))
        .env("LITHIUM_STATE_DIR", folder.path().join("state"))
        .env_remove("LITHIUM_HOME")
        .env("HOME", &home)
        .env("LITHIUM_SOCKET", folder.socket(SOCKET))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let started = Instant::now();
    let status = loop {
        match daemon.try_wait().unwrap() {
            Some(status) => break Some(status),
            None if started.elapsed() > HUNG => break None,
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    if status.is_none() {
        let _ = daemon.kill();
        let _ = daemon.wait();
    }

    assert!(status.is_some_and(|status| !status.success()), "the daemon did not stop, failing: {status:?}");
    let made: Vec<_> = std::fs::read_dir(&home).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert!(made.is_empty(), "the daemon made {made:?} in the home directory");
}
