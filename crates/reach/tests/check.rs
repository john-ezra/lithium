//! The check judged over a probe that reaches for one thing on purpose: each thing planted must fail it, wherever
//! in the program it is done, and a probe that reaches only for what is allowed must pass, so that the check can
//! never become one that passes whatever happens.

#![cfg(target_os = "linux")]

use nullcode_reach::{Address, Allowed, Breach, Places, Reach};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const PROBE: &str = env!("CARGO_BIN_EXE_reach-probe");

/// Places of the probe's own, removed with everything in them when dropped.
struct Probed {
    places: Places,
    directory: PathBuf,
}

impl Probed {
    fn new(test: &str) -> Self {
        let directory = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("nullcode-reach-test-{test}-{}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).create(&directory).unwrap();
        std::fs::create_dir(directory.join("state")).unwrap();
        let places = Places {
            home: std::fs::canonicalize(std::env::var_os("HOME").expect("HOME is set")).unwrap(),
            state: directory.join("state"),
            socket: directory.join("nullcoded.sock"),
            folder: directory.join("folder"),
            programs: vec![PROBE.into()],
        };
        Self { places, directory }
    }

    /// What the probe reached for doing `act`, and what of it is not allowed.
    fn run(&self, act: &[&str]) -> (Vec<Reach>, Vec<Breach>) {
        let mut probe = Command::new(PROBE);
        probe.args(act).env_clear();
        let observation = nullcode_reach::Observed::start(probe).unwrap().finish(Duration::from_secs(10)).unwrap();
        assert!(observation.status.success(), "the probe failed doing {act:?}");
        let breaches = Allowed::new(&self.places).unwrap().breaches(&observation.reaches);
        (observation.reaches, breaches)
    }
}

impl Drop for Probed {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

/// A file in the home directory, there only while this lives.
struct Planted(PathBuf);

impl Planted {
    fn new(test: &str) -> Self {
        let home = std::fs::canonicalize(std::env::var_os("HOME").expect("HOME is set")).unwrap();
        let path = home.join(format!(".nullcode-reach-{test}-{}", std::process::id()));
        std::fs::write(&path, "Planted by nullcode-reach's tests, which remove it.\n").unwrap();
        Self(path)
    }

    fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

impl Drop for Planted {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn breached(breaches: &[Breach], reach: &Reach) -> bool {
    breaches.iter().any(|breach| breach.reach == *reach)
}

fn read(path: &Path) -> Reach {
    Reach::Open { path: path.to_owned(), opened: Some(path.to_owned()) }
}

const REFUSED: &str = "127.0.0.1:9";

fn connection() -> Reach {
    Reach::Address { call: "connect", address: Address::Inet(REFUSED.parse().unwrap()) }
}

#[test]
fn a_probe_that_reaches_only_what_is_allowed_passes() {
    let probed = Probed::new("allowed");
    let kept = probed.places.state.join("kept");
    std::fs::write(&kept, "").unwrap();

    let (reached, breaches) = probed.run(&["read", kept.to_str().unwrap()]);
    let (connected, more) = probed.run(&["connect-unix", probed.places.socket.to_str().unwrap()]);

    assert!(reached.contains(&read(&kept)), "the read was not seen: {reached:#?}");
    let to_the_socket = Reach::Address { call: "connect", address: Address::Unix(probed.places.socket.clone()) };
    assert!(connected.contains(&to_the_socket), "the connection was not seen: {connected:#?}");
    assert!(breaches.is_empty() && more.is_empty(), "allowed reaches were judged breaches: {breaches:#?} {more:#?}");
}

#[test]
fn a_planted_connection_fails_the_check() {
    let probed = Probed::new("connection");

    let (_, breaches) = probed.run(&["connect", REFUSED]);

    assert!(breached(&breaches, &connection()), "the connection passed: {breaches:#?}");
    assert!(breached(&breaches, &Reach::Socket { family: libc::AF_INET }), "the socket passed: {breaches:#?}");
}

#[test]
fn a_planted_read_under_the_home_directory_fails_the_check() {
    let probed = Probed::new("home");
    let planted = Planted::new("home");

    let (_, breaches) = probed.run(&["read", planted.path()]);

    let breach = breaches.iter().find(|breach| breach.reach == read(&planted.0));
    assert!(breach.is_some_and(|breach| breach.why.contains("home directory")), "the read passed: {breaches:#?}");
}

#[test]
fn a_planted_name_lookup_fails_the_check() {
    let probed = Probed::new("lookup");

    let (_, breaches) = probed.run(&["look-up", "localhost"]);

    // glibc reads which services to ask before it asks any, whichever they are.
    let services = Path::new("/etc/nsswitch.conf");
    let read_services =
        breaches.iter().any(|breach| matches!(&breach.reach, Reach::Open { path, .. } if path == services));
    assert!(read_services, "the lookup passed: {breaches:#?}");
}

#[test]
fn what_a_thread_of_the_program_reaches_is_seen() {
    let probed = Probed::new("thread");

    let (_, breaches) = probed.run(&["in-thread", "connect", REFUSED]);

    assert!(breached(&breaches, &connection()), "the connection passed: {breaches:#?}");
}

#[test]
fn what_a_process_the_program_starts_reaches_is_seen() {
    let probed = Probed::new("child");
    let planted = Planted::new("child");

    let (_, breaches) = probed.run(&["in-child", "read", planted.path()]);

    assert!(breached(&breaches, &Reach::Exec { path: PROBE.into() }), "starting the child passed: {breaches:#?}");
    assert!(breached(&breaches, &read(&planted.0)), "the child's read passed: {breaches:#?}");
}
