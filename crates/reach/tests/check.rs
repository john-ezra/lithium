//! The check judged over a probe that reaches for one thing on purpose: each thing planted must fail it, wherever
//! in the program it is done, and a probe that reaches only for what is allowed must pass, so that the check can
//! never become one that passes whatever happens. The home directory judged is one of the test's own, so nothing
//! here touches the real one.

#![cfg(target_os = "linux")]

use nullcode_reach::{Address, Allowed, Breach, Observed, Places, Reach};
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const PROBE: &str = env!("CARGO_BIN_EXE_reach-probe");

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
        let directory = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("nullcode-reach-test-{test}-{}", std::process::id()));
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

/// A pseudo-terminal: the side a program reads and writes as its terminal, and the other side, which keeps it open.
fn terminal() -> (OwnedFd, OwnedFd) {
    let (mut other, mut program) = (0, 0);
    // SAFETY: the two descriptors are written by the call, which is given no name, settings, or size.
    let made =
        unsafe { libc::openpty(&mut other, &mut program, std::ptr::null_mut(), std::ptr::null(), std::ptr::null()) };
    assert_eq!(made, 0, "cannot open a pseudo-terminal: {}", std::io::Error::last_os_error());
    // SAFETY: both descriptors were just made and nothing else owns them.
    unsafe { (OwnedFd::from_raw_fd(program), OwnedFd::from_raw_fd(other)) }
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
fn a_pair_of_sockets_of_another_family_than_unix_fails_the_check() {
    let probed = Probed::new("socket-pair");

    let (_, breaches) = probed.run(&["socket-pair", &libc::AF_INET.to_string()]);

    assert!(breached(&breaches, &Reach::Socket { family: libc::AF_INET }), "the pair passed: {breaches:#?}");
}

#[test]
fn reading_an_attribute_of_a_directory_on_the_way_to_an_allowed_place_fails_the_check() {
    let mut probed = Probed::new("attribute");
    probed.places.folder = probed.places.home.join("project");
    std::fs::create_dir(&probed.places.folder).unwrap();

    let (_, breaches) = probed.run(&["read-attribute", str(&probed.places.home)]);

    let read = format!("getxattr {}: ", probed.places.home.display());
    assert!(reported(&breaches, &read), "the attribute was read: {breaches:#?}");
}

#[test]
fn a_planted_connection_fails_the_check() {
    let probed = Probed::new("connection");

    let (_, breaches) = probed.run(&["connect", REFUSED]);

    assert!(breached(&breaches, &connection()), "the connection passed: {breaches:#?}");
    assert!(breached(&breaches, &Reach::Socket { family: libc::AF_INET }), "the socket passed: {breaches:#?}");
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
fn a_planted_look_at_a_file_in_the_home_directory_fails_the_check() {
    let probed = Probed::new("look");

    let (_, breaches) = probed.run(&["look-at", str(&probed.secret)]);

    assert!(reported(&breaches, str(&probed.secret)), "the look passed: {breaches:#?}");
}

#[test]
fn looking_at_a_working_directory_in_the_home_directory_by_an_empty_path_fails_the_check() {
    let probed = Probed::new("empty-path");

    let mut looking = probe(&["look-at-working-directory"]);
    looking.current_dir(&probed.places.home);
    let (_, breaches) = probed.observe(looking);

    let home = probed.places.home.display();
    assert!(reported(&breaches, &format!("statx {home}: ")), "the look passed: {breaches:#?}");
}

#[test]
fn a_hard_link_from_the_home_directory_into_the_state_directory_fails_the_check() {
    let probed = Probed::new("hard-link");
    let copy = probed.places.state.join("copy");

    let (_, linked) = probed.run(&["hard-link", str(&probed.secret), str(&copy)]);
    let (_, read) = probed.run(&["read", str(&copy)]);

    assert!(copy.exists(), "the probe made no link, so this tests nothing");
    assert!(reported(&linked, str(&probed.secret)), "the link passed: {linked:#?}");
    // Once made, the link is the state directory's own file, as the kernel sees it.
    assert!(read.is_empty(), "{read:#?}");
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
fn a_link_then_dot_dot_on_the_way_to_the_socket_fails_the_check() {
    let probed = Probed::new("socket-dot-dot");
    let other = probed.path("elsewhere/nullcoded.sock");
    let _listening = UnixListener::bind(&other).unwrap();
    std::fs::create_dir(probed.path("elsewhere/inner")).unwrap();
    std::os::unix::fs::symlink(probed.path("elsewhere/inner"), probed.path("run/link")).unwrap();

    let (_, breaches) = probed.run(&["connect-unix", str(&probed.path("run/link/../nullcoded.sock"))]);

    assert!(reported(&breaches, str(&other)), "the connection to another socket passed: {breaches:#?}");
}

#[test]
fn a_link_then_dot_dot_into_the_home_directory_fails_the_check_though_nothing_is_there() {
    let probed = Probed::new("file-dot-dot");
    std::fs::create_dir(probed.path("home/inner")).unwrap();
    std::os::unix::fs::symlink(probed.path("home/inner"), probed.places.state.join("link")).unwrap();
    let absent = probed.places.state.join("link/../absent");

    let (_, breaches) = probed.run(&["read", str(&absent)]);

    assert!(reported(&breaches, str(&probed.path("home/absent"))), "the attempt passed: {breaches:#?}");
}

#[test]
fn a_link_in_the_home_directory_read_on_the_way_to_an_allowed_file_fails_the_check() {
    let probed = Probed::new("link-on-the-way");
    let kept = probed.places.state.join("kept");
    std::fs::write(&kept, "").unwrap();
    std::fs::create_dir(probed.path("home/inner")).unwrap();
    std::os::unix::fs::symlink(probed.path("home/inner"), probed.places.state.join("a")).unwrap();
    std::os::unix::fs::symlink(&kept, probed.path("home/inner/b")).unwrap();

    let (_, breaches) = probed.run(&["read", str(&probed.places.state.join("a/b"))]);

    assert!(
        reported(&breaches, &format!("link on its way lies at {}", probed.path("home/inner/b").display())),
        "{breaches:#?}"
    );
}

/// A directory in the state directory, and beside it `escape`, a link to the file in the home directory.
fn removable_with_an_escape_beside_it(probed: &Probed) -> PathBuf {
    let directory = probed.places.state.join("sub");
    std::fs::create_dir(&directory).unwrap();
    std::os::unix::fs::symlink(&probed.secret, probed.places.state.join("escape")).unwrap();
    directory
}

#[test]
fn a_path_named_from_a_removed_directory_held_open_fails_the_check() {
    let probed = Probed::new("removed-descriptor");
    let directory = removable_with_an_escape_beside_it(&probed);

    let (_, breaches) = probed.run(&["look-from-removed", str(&directory), "../escape", "descriptor"]);

    assert!(!directory.exists(), "the probe removed nothing, so this tests nothing");
    assert!(reported(&breaches, "could not read the directory newfstatat names its path from"), "{breaches:#?}");
}

#[test]
fn a_path_named_from_a_removed_working_directory_fails_the_check() {
    let probed = Probed::new("removed-working");
    let directory = removable_with_an_escape_beside_it(&probed);

    let (_, breaches) = probed.run(&["look-from-removed", str(&directory), "../escape", "working-directory"]);

    assert!(!directory.exists(), "the probe removed nothing, so this tests nothing");
    assert!(reported(&breaches, "could not read the directory newfstatat names its path from"), "{breaches:#?}");
}

#[test]
fn entering_new_namespaces_fails_the_check_and_ends_the_program_before_it_does() {
    let probed = Probed::new("unshare");

    let (reached, breaches) = probed.run(&["unshare-and-mount", str(&probed.secret), str(&probed.places.state)]);

    assert!(reported(&breaches, "unshare"), "entering new namespaces passed: {breaches:#?}");
    let mounted = reached.iter().any(|reach| matches!(reach, Reach::Refused { call, .. } if call == "mount"));
    assert!(!mounted, "the program went on past the call that took it out of view: {reached:#?}");
}

#[test]
fn a_bind_mount_fails_the_check() {
    let probed = Probed::new("mount");

    let (_, breaches) = probed.run(&["bind-mount", str(&probed.secret), str(&probed.places.state)]);

    assert!(reported(&breaches, "mount"), "the mount passed: {breaches:#?}");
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
fn a_process_started_in_a_new_namespace_fails_the_check() {
    let probed = Probed::new("clone-namespace");

    let (_, breaches) = probed.run(&["clone-into-namespace"]);

    assert!(reported(&breaches, "clone into new namespaces"), "the new namespace passed: {breaches:#?}");
}

#[test]
fn an_open_resolved_inside_a_root_of_the_programs_choosing_fails_the_check() {
    let probed = Probed::new("in-root");
    let kept = probed.places.state.join("kept");
    std::fs::write(&kept, "").unwrap();

    let (_, breaches) = probed.run(&["open-in-root", str(&probed.places.state), "/kept"]);

    assert!(reported(&breaches, "RESOLVE_IN_ROOT"), "the open in a root of its own passed: {breaches:#?}");
    assert_eq!(breaches.len(), 1, "the open was judged again after it was refused: {breaches:#?}");
}

#[test]
fn a_device_request_other_than_a_terminals_fails_the_check() {
    let probed = Probed::new("control");

    // SIOCGIFCONF, which lists the network interfaces.
    let (_, breaches) = probed.run(&["control", "0x8912"]);

    assert!(reported(&breaches, "ioctl request 0x8912"), "the request passed: {breaches:#?}");
}

#[test]
fn pushing_input_into_the_terminal_as_if_typed_fails_the_check() {
    let probed = Probed::new("push-input");

    // TIOCSTI, a terminal's own request, which no program here needs.
    let (_, breaches) = probed.run(&["control", "0x5412"]);

    assert!(reported(&breaches, "ioctl request 0x5412"), "the request passed: {breaches:#?}");
}

#[test]
fn the_terminal_requests_every_c_library_makes_for_the_terminals_settings_pass() {
    let probed = Probed::new("terminal-settings");

    let requests = [
        libc::TCGETS,
        libc::TCSETS,
        libc::TCSETSW,
        libc::TCSETSF,
        libc::TCGETS2,
        libc::TCSETS2,
        libc::TCSETSW2,
        libc::TCSETSF2,
    ];
    for request in requests {
        let (program_side, _other) = terminal();
        let mut asking = probe(&["control", &format!("{request:#x}")]);
        asking.stdin(program_side);
        let (_, breaches) = probed.observe(asking);
        assert!(breaches.is_empty(), "request {request:#x} was refused: {breaches:#?}");
    }
}

/// Node asks whether each standard stream is a terminal, which the daemon gives it as pipes.
#[test]
fn a_terminals_request_of_a_pipe_which_fails_it_passes() {
    let probed = Probed::new("pipe-request");

    let mut asking = probe(&["control", &format!("{:#x}", libc::TCGETS2)]);
    asking.stdin(std::process::Stdio::piped());
    let (_, breaches) = probed.observe(asking);

    assert!(breaches.is_empty(), "the request of a pipe was refused: {breaches:#?}");
}

#[test]
fn setting_a_descriptor_to_be_read_without_waiting_passes_whatever_it_is() {
    let probed = Probed::new("nonblocking");

    // Standard input is /dev/null.
    let (_, breaches) = probed.run(&["control", &format!("{:#x}", libc::FIONBIO)]);

    assert!(breaches.is_empty(), "the request was refused: {breaches:#?}");
}

#[test]
fn a_terminals_request_of_what_is_not_a_terminal_fails_the_check() {
    let probed = Probed::new("not-a-terminal");

    // Standard input is /dev/null.
    let (_, breaches) = probed.run(&["control", &format!("{:#x}", libc::TCGETS)]);

    assert!(reported(&breaches, "not a terminal"), "the request passed: {breaches:#?}");
}

#[test]
fn waiting_with_the_calls_64_bit_arm_has_in_place_of_poll_passes() {
    let probed = Probed::new("wait");

    let (_, breaches) = probed.run(&["wait-without-poll"]);

    assert!(breaches.is_empty(), "waiting was refused: {breaches:#?}");
}

#[test]
fn watching_a_directory_on_the_way_to_an_allowed_place_fails_the_check() {
    let mut probed = Probed::new("watch");
    probed.places.folder = probed.places.home.join("project");
    std::fs::create_dir(&probed.places.folder).unwrap();

    let (_, breaches) = probed.run(&["watch", str(&probed.places.home)]);

    // No rule lists either call a watch needs, so the first is refused, named by its number, and ends it.
    let refused = [libc::SYS_inotify_init1, libc::SYS_inotify_add_watch].map(|call| format!("system call {call}"));
    assert!(refused.iter().any(|call| reported(&breaches, call)), "the watch passed: {breaches:#?}");
}

#[test]
fn a_descriptor_set_to_signal_a_process_fails_the_check() {
    let probed = Probed::new("fcntl");

    let (_, breaches) = probed.run(&["fcntl", &libc::F_SETOWN.to_string()]);

    assert!(reported(&breaches, &format!("fcntl command {:#x}", libc::F_SETOWN)), "the command passed: {breaches:#?}");
}

#[test]
fn a_process_option_that_reaches_another_process_fails_the_check() {
    let probed = Probed::new("prctl");

    let (_, breaches) = probed.run(&["prctl", &libc::PR_SCHED_CORE.to_string()]);

    let option = format!("prctl option {:#x}", libc::PR_SCHED_CORE);
    assert!(reported(&breaches, &option), "the option passed: {breaches:#?}");
}

#[test]
fn asking_about_another_process_fails_the_check() {
    let probed = Probed::new("ask-about");

    let (_, breaches) = probed.run(&["ask-about", "1"]);

    assert!(reported(&breaches, "sched_getaffinity on process 1"), "asking about process 1 passed: {breaches:#?}");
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

#[test]
fn reading_the_capabilities_of_another_process_fails_the_check() {
    let probed = Probed::new("capabilities");

    let (_, own) = probed.run(&["capabilities-of", "0"]);
    let (_, other) = probed.run(&["capabilities-of", "1"]);

    assert!(own.is_empty(), "reading its own was refused: {own:#?}");
    assert!(reported(&other, "capget of process 1"), "reading another's passed: {other:#?}");
}

#[test]
fn a_call_no_rule_lists_fails_the_check() {
    let probed = Probed::new("unlisted");

    let (_, breaches) = probed.run(&["call", "999"]);

    assert!(reported(&breaches, "999"), "the unlisted call passed: {breaches:#?}");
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

    assert!(reported(&breaches, &format!("exec {PROBE}")), "starting the child passed: {breaches:#?}");
    assert!(reported(&breaches, &format!("open {}", probed.secret.display())), "the read passed: {breaches:#?}");
}
