use lithium_testing::TestFolder;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const HUNG: Duration = Duration::from_secs(120);

#[cfg(unix)]
#[test]
fn doctor_distinguishes_a_busy_home_on_another_socket_from_an_idle_daemon() {
    let folder = TestFolder::new("lithium-doctor", "/socket".len());
    let home = folder.path().join(".lithium");
    let mut doctor = Command::new(env!("CARGO_BIN_EXE_lithiumd"));
    doctor
        .arg("doctor")
        .env_clear()
        .env("HOME", folder.path())
        .env("LITHIUM_HOME", &home)
        .env("LITHIUM_SOCKET", folder.socket("socket"));

    let store = lithiumd::Store::open(&home).unwrap();
    assert_eq!(doctor.output().unwrap().status.code(), Some(1));
    drop(store);
    assert!(doctor.output().unwrap().status.success());
}

/// `LITHIUM_STATE_DIR` is a setting the daemon no longer reads.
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

/// The desktop app starts the daemon from a thread that blocks every signal, which the daemon would inherit.
#[cfg(unix)]
#[test]
fn a_daemon_started_with_every_signal_blocked_still_stops_when_terminated() {
    use std::os::unix::process::CommandExt;
    const SOCKET: &str = "lithiumd.sock";
    let folder = TestFolder::new("lithiumd-blocked-test", "/".len() + SOCKET.len());
    let socket = folder.socket(SOCKET);
    let mut daemon = Command::new(env!("CARGO_BIN_EXE_lithiumd"));
    daemon
        .env_clear()
        .env("HOME", folder.path())
        .env("LITHIUM_HOME", folder.path().join("home"))
        .env("LITHIUM_SOCKET", &socket)
        .env("LITHIUM_LISTEN", "")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: the closure runs in the forked child and only fills a set on its stack and changes its signal mask.
    unsafe {
        daemon.pre_exec(|| {
            let mut all = std::mem::zeroed();
            libc::sigfillset(&mut all);
            libc::pthread_sigmask(libc::SIG_SETMASK, &all, std::ptr::null_mut());
            Ok(())
        });
    }
    let mut daemon = daemon.spawn().unwrap();
    let started = Instant::now();
    while !socket.exists() && started.elapsed() < HUNG {
        std::thread::sleep(Duration::from_millis(5));
    }

    // SAFETY: the signal goes to the one process this test started and still holds.
    unsafe { libc::kill(daemon.id() as libc::pid_t, libc::SIGTERM) };
    let stopped = loop {
        match daemon.try_wait().unwrap() {
            Some(status) => break Some(status),
            None if started.elapsed() > HUNG => break None,
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    if stopped.is_none() {
        let _ = daemon.kill();
        let _ = daemon.wait();
    }
    // One terminated before it watches for the signal ends by it at once, which is stopping too.
    assert!(stopped.is_some(), "the daemon went on when terminated");
}
