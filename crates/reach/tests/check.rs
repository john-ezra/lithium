//! The check judged over a probe that reaches for one thing on purpose: each thing planted must fail it, wherever
//! in the program it is done, and a probe that reaches only for what is allowed must pass, so that the check can
//! never become one that passes whatever happens. The home directory judged is one of the test's own, so nothing
//! here touches the real one.

#![cfg(target_os = "linux")]

use nullcode_protocol::temporary_path_for_sockets;
use nullcode_reach::{Address, Allowed, Breach, Observed, Places, Reach};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const PROBE: &str = env!("CARGO_BIN_EXE_reach-probe");

/// The most that a path inside a probe's directory, at which a test binds a socket or has the probe reach one, adds
/// to the directory's own.
const SOCKETS_INSIDE: usize = 32;

/// Places of the probe's own, with a file planted in its home directory, removed with everything in them when
/// dropped.
struct Probed {
    places: Places,
    directory: PathBuf,
    /// A file in the home directory.
    secret: PathBuf,
}

impl Probed {
    fn new(test: &str) -> Self {
        let name = format!("nullcode-reach-test-{test}-{}", std::process::id());
        let directory = temporary_path_for_sockets(&name, SOCKETS_INSIDE).unwrap();
        std::fs::DirBuilder::new().mode(0o700).create(&directory).unwrap();
        for made in ["home", "state", "run", "folder", "elsewhere"] {
            std::fs::create_dir(directory.join(made)).unwrap();
        }
        let secret = directory.join("home/secret");
        std::fs::write(&secret, "Another tool's credential.\n").unwrap();
        let places = Places {
            home: directory.join("home"),
            state: directory.join("state"),
            socket: directory.join("run/nullcoded.sock"),
            folder: directory.join("folder"),
            programs: vec![PROBE.into()],
        };
        Self { places, directory, secret }
    }

    fn path(&self, path: &str) -> PathBuf {
        self.directory.join(path)
    }

    /// What the probe reached for doing `act`, and what of it is not allowed.
    fn run(&self, act: &[&str]) -> (Vec<Reach>, Vec<Breach>) {
        self.observe(probe(act))
    }

    /// What `probe` reached for, and what of it is not allowed.
    fn observe(&self, probe: Command) -> (Vec<Reach>, Vec<Breach>) {
        let act: Vec<_> = probe.get_args().map(|arg| arg.to_owned()).collect();
        let observation = Observed::start(probe).unwrap().finish(Duration::from_secs(10)).unwrap();
        let ended = observation.status.success() || observation.ended_at.is_some();
        assert!(ended, "the probe failed doing {act:?}");
        let breaches = Allowed::new(&self.places).unwrap().breaches(&observation.reaches);
        (observation.reaches.into_iter().map(|reached| reached.reach).collect(), breaches)
    }
}

/// The probe, set to do `act` with nothing in its environment and nothing on its standard input.
fn probe(act: &[&str]) -> Command {
    let mut probe = Command::new(PROBE);
    probe.args(act).env_clear().stdin(std::process::Stdio::null());
    probe
}

impl Drop for Probed {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

fn breached(breaches: &[Breach], reach: &Reach) -> bool {
    breaches.iter().any(|breach| breach.reach == *reach)
}

/// Whether a breach's report says `words`.
fn reported(breaches: &[Breach], words: &str) -> bool {
    breaches.iter().any(|breach| breach.to_string().contains(words))
}

fn str(path: &Path) -> &str {
    path.to_str().unwrap()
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
    let _listening = UnixListener::bind(&probed.places.socket).unwrap();

    let (reached, breaches) = probed.run(&["read", str(&kept)]);
    let (connected, more) = probed.run(&["connect-unix", str(&probed.places.socket)]);

    let shown = |reaches: &[Reach]| reaches.iter().map(ToString::to_string).collect::<Vec<_>>();
    assert!(shown(&reached).contains(&format!("open {}", kept.display())), "the read was not seen: {reached:#?}");
    let connect = format!("connect unix:{}", probed.places.socket.display());
    assert!(shown(&connected).contains(&connect), "the connection was not seen: {connected:#?}");
    assert!(breaches.is_empty() && more.is_empty(), "allowed reaches were judged breaches: {breaches:#?} {more:#?}");
}

#[test]
fn a_planted_connection_fails_the_check() {
    let probed = Probed::new("connection");

    let (_, breaches) = probed.run(&["connect", REFUSED]);

    assert!(breached(&breaches, &connection()), "the connection passed: {breaches:#?}");
}

fn sent(call: &'static str, address: &str) -> Reach {
    Reach::Address { call, address: Address::Inet(address.parse().unwrap()) }
}

#[test]
fn a_planted_message_sent_with_sendmsg_fails_the_check() {
    let probed = Probed::new("sendmsg");

    let (_, breaches) = probed.run(&["send-message", REFUSED]);

    assert!(breached(&breaches, &sent("sendmsg", REFUSED)), "the message passed: {breaches:#?}");
}

#[test]
fn a_message_that_points_at_an_address_of_no_length_names_no_destination() {
    let probed = Probed::new("sendmsg-nowhere");

    let (_, breaches) = probed.run(&["send-message-nowhere", REFUSED]);

    let named = |breach: &Breach| matches!(breach.reach, Reach::Address { .. } | Reach::Unseen { .. });
    assert!(!breaches.iter().any(named), "a message to no destination was judged by one: {breaches:#?}");
}

#[test]
fn each_planted_message_sent_with_one_sendmmsg_fails_the_check() {
    let probed = Probed::new("sendmmsg");

    let (_, breaches) = probed.run(&["send-messages", REFUSED, "127.0.0.1:10"]);

    for address in [REFUSED, "127.0.0.1:10"] {
        assert!(breached(&breaches, &sent("sendmmsg", address)), "the message to {address} passed: {breaches:#?}");
    }
}

#[test]
fn a_planted_read_under_the_home_directory_fails_the_check() {
    let probed = Probed::new("home");

    let (_, breaches) = probed.run(&["read", str(&probed.secret)]);

    assert!(reported(&breaches, &format!("open {}", probed.secret.display())), "the read passed: {breaches:#?}");
    assert!(reported(&breaches, "home directory"), "the read was not refused for the home directory: {breaches:#?}");
}

#[test]
fn a_read_in_a_threads_folder_under_the_home_directory_passes() {
    let mut probed = Probed::new("folder");
    probed.places.folder = probed.places.home.join("project");
    std::fs::create_dir(&probed.places.folder).unwrap();
    let notes = probed.places.folder.join("notes");
    std::fs::write(&notes, "").unwrap();

    let (reached, breaches) = probed.run(&["read", str(&notes)]);

    assert!(reached.iter().any(|reach| reach.to_string() == format!("open {}", notes.display())), "{reached:#?}");
    assert!(breaches.is_empty(), "the folder's file was judged a breach: {breaches:#?}");
}

#[test]
fn a_link_at_the_socket_path_to_another_socket_fails_the_check() {
    let probed = Probed::new("socket-link");
    let other = probed.path("elsewhere/other.sock");
    let _listening = UnixListener::bind(&other).unwrap();
    std::os::unix::fs::symlink(&other, &probed.places.socket).unwrap();

    let (_, breaches) = probed.run(&["connect-unix", str(&probed.places.socket)]);

    assert!(reported(&breaches, str(&other)), "the connection to another socket passed: {breaches:#?}");
}

#[test]
fn a_process_that_asks_not_to_be_traced_fails_the_check_and_is_never_started() {
    let probed = Probed::new("untraced");
    let marker = probed.path("elsewhere/ran");

    let (_, breaches) = probed.run(&["clone-untraced", str(&marker)]);
    std::thread::sleep(Duration::from_millis(600));

    assert!(reported(&breaches, "CLONE_UNTRACED"), "the untraced process passed: {breaches:#?}");
    assert!(!marker.exists(), "the process that asked not to be traced ran on, unobserved");
}

#[test]
fn the_overcommit_setting_glibc_reads_as_a_thread_gives_part_of_its_heap_back_passes() {
    let probed = Probed::new("give-back");

    // Each block is under the 128 KiB from which glibc maps a block apart, and the two freed together are over the
    // 128 KiB it keeps free at the top of a thread's heap, past which it gives the rest back.
    let (reached, breaches) = probed.run(&["in-thread", "free", &(100 * 1024).to_string()]);

    let read = "open /proc/sys/vm/overcommit_memory";
    assert!(reached.iter().any(|reach| reach.to_string() == read), "the setting was not read: {reached:#?}");
    assert!(breaches.is_empty(), "reading the setting was refused: {breaches:#?}");
}

/// Node sets up a ring as it starts, through which it would open and read files out of the observer's sight.
#[test]
fn setting_up_an_io_uring_fails_as_on_a_kernel_without_it_and_reaches_nothing() {
    let probed = Probed::new("io-uring");

    let (reached, breaches) = probed.run(&["io-uring-setup"]);
    let (_, used) = probed.run(&["call", &libc::SYS_io_uring_enter.to_string()]);

    assert!(reached.contains(&Reach::Denied { call: "io_uring_setup" }), "the call was not seen: {reached:#?}");
    assert!(breaches.is_empty(), "the call was judged a breach: {breaches:#?}");
    assert!(reported(&used, "io_uring_enter"), "using a ring passed: {used:#?}");
}

/// A link the observer cannot read leaves where the path leads unknown, whatever the rules allow.
#[test]
fn a_path_through_a_link_the_observer_cannot_read_fails_the_check_as_unseen() {
    let probed = Probed::new("unread-link");
    // Process 1's working directory is a link only its own user may read.
    assert!(std::fs::read_link("/proc/1/cwd").is_err(), "the test needs a link it cannot read, so not to run as root");

    let (reached, breaches) = probed.run(&["read", "/proc/1/cwd/etc"]);

    let unseen = |reach: &Reach| matches!(reach, Reach::Unseen { what } if what.contains("the link at /proc/1/cwd"));
    assert!(reached.iter().any(unseen), "the link was taken as read: {reached:#?}");
    assert!(reported(&breaches, "cannot be seen"), "the path passed: {breaches:#?}");
}

/// Only a part that is missing, or a file where a directory should be, ends a path the kernel goes no further along;
/// a part the observer may not look at leaves where the path leads unknown, though every rule allows its name.
#[test]
fn a_path_through_a_directory_the_observer_may_not_search_fails_the_check_as_unseen() {
    use std::os::unix::fs::PermissionsExt;
    let probed = Probed::new("unsearchable");
    let locked = probed.places.folder.join("locked");
    std::fs::create_dir_all(locked.join("inside")).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let barred = std::fs::symlink_metadata(locked.join("inside")).is_err();

    let (reached, breaches) = probed.run(&["read", str(&locked.join("inside/file"))]);

    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(barred, "the test needs a directory it may not search, so not to run as root");
    let part = format!("the part at {}", locked.join("inside").display());
    let unseen = |reach: &Reach| matches!(reach, Reach::Unseen { what } if what.contains(&part));
    assert!(reached.iter().any(unseen), "the path was judged by its name: {reached:#?}");
    assert!(reported(&breaches, "cannot be seen"), "the path passed: {breaches:#?}");
}

#[test]
fn a_call_the_observer_cannot_read_fails_the_check() {
    let output = Command::new(PROBE).args(["observe-unable", "read", "/etc/hostname"]).env_clear().output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));

    let seen = String::from_utf8_lossy(&output.stdout);
    let said = "the observer could not read a call the program made: Input/output error";
    assert!(seen.contains(said), "the observer did not say plainly what it could not see: {seen}");
}

#[test]
fn a_planted_name_lookup_fails_the_check() {
    let probed = Probed::new("lookup");

    let (_, breaches) = probed.run(&["look-up", "localhost"]);

    // Whichever services glibc asks, it reads which to ask first. It then reaches past files either way: a resolver's
    // address to ask it, or, with the two addresses every system gives localhost, a socket of each family to choose
    // between them. The first refused call ends it, so which is reported depends on the services this system asks.
    assert!(reported(&breaches, "open /etc/nsswitch.conf"), "the lookup's files passed: {breaches:#?}");
    let socket = breaches.iter().any(|breach| matches!(breach.reach, Reach::Socket { .. }));
    let address = breaches.iter().any(|breach| matches!(breach.reach, Reach::Address { .. }));
    assert!(socket || address, "the lookup's sockets passed: {breaches:#?}");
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

    let (_, breaches) = probed.run(&["in-child", "read", str(&probed.secret)]);

    assert!(reported(&breaches, &format!("open {}", probed.secret.display())), "the read passed: {breaches:#?}");
}
