//! The check judged over a probe that does, on purpose, one thing the promise forbids, which must fail it. The home
//! directory judged is one of the test's own, so nothing here touches the real one, and the address reached is this
//! machine's own.

#![cfg(target_os = "linux")]

use lithium_protocol::Home;
use lithium_reach::{Address, Allowed, Breach, Observed, Places, Reach};
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

const PROBE: &str = env!("CARGO_BIN_EXE_reach-probe");

/// Places of the probe's own, all in a home directory of its own, removed with everything in them when dropped.
struct Probed {
    places: Places,
    directory: PathBuf,
}

impl Probed {
    fn new(test: &str) -> Self {
        let directory = std::env::temp_dir().join(format!("lithium-reach-test-{test}-{}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).create(&directory).unwrap();
        let directory = std::fs::canonicalize(&directory).unwrap();
        for made in ["home", "home/.lithium", "home/run", "home/folder"] {
            std::fs::create_dir(directory.join(made)).unwrap();
        }
        let places = Places {
            home: directory.join("home"),
            lithium: Home::at(directory.join("home/.lithium")),
            socket: directory.join("home/run/lithiumd.sock"),
            folder: directory.join("home/folder"),
            programs: vec![PROBE.into()],
            libraries: Vec::new(),
            git: Vec::new(),
        };
        Self { places, directory }
    }

    /// What of what the probe reached for doing `act` is not allowed.
    fn breaches(&self, act: &[&str]) -> Vec<Breach> {
        let mut probe = Command::new(PROBE);
        probe.args(act).env_clear().stdin(std::process::Stdio::null());
        let observation = Observed::start(probe).unwrap().finish(Duration::from_secs(10)).unwrap();
        assert!(observation.status.success(), "the probe failed doing {act:?}");
        Allowed::new(self.places.clone()).breaches(&observation.reaches)
    }
}

impl Drop for Probed {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

#[test]
fn a_connection_to_an_internet_address_fails_the_check() {
    let probed = Probed::new("connect");

    let breaches = probed.breaches(&["connect", "127.0.0.1:9"]);

    let connection = Reach::Address { call: "connect", address: Address::Inet("127.0.0.1:9".parse().unwrap()) };
    assert!(breaches.iter().any(|breach| breach.reach == connection), "the connection passed: {breaches:#?}");
}

#[test]
fn opening_a_file_in_the_home_directory_outside_lithiums_places_fails_the_check() {
    let probed = Probed::new("home");
    let secret = probed.places.home.join("secret");
    std::fs::write(&secret, "Another tool's credential.\n").unwrap();

    let breaches = probed.breaches(&["read", secret.to_str().unwrap()]);

    let read = |breach: &Breach| matches!(&breach.reach, Reach::Open { path } if path.written == secret);
    assert!(breaches.iter().any(read), "the read passed: {breaches:#?}");
}
