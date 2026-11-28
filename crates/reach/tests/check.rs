//! The check judged over a probe that reaches for one thing on purpose: each thing planted must fail it, wherever
//! in the program it is done, and a probe that reaches only for what is allowed must pass, so that the check can
//! never become one that passes whatever happens. The home directory judged is one of the test's own, so nothing
//! here touches the real one.

#![cfg(target_os = "linux")]

use nullcode_protocol::temporary_path_for_sockets;
use nullcode_reach::{Address, Allowed, Breach, Held, Observed, Places, Reach};
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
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

/// The controller side of a new pseudo-terminal, as the daemon opens one for a thread's terminal.
fn controller() -> std::fs::File {
    let mut opening = std::fs::OpenOptions::new();
    opening.read(true).write(true).custom_flags(libc::O_NOCTTY).open("/dev/ptmx").unwrap()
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

/// Node asks whether each standard stream is a terminal, which the daemon gives it as pipes.
#[test]
fn asking_whether_a_pipe_is_a_terminal_is_held_and_any_other_terminal_request_of_one_fails() {
    let probed = Probed::new("pipe-request");
    let of_a_pipe = |request: libc::c_ulong| {
        let mut asking = probe(&["control", &format!("{request:#x}")]);
        asking.stdin(std::process::Stdio::piped());
        probed.observe(asking)
    };

    for request in [libc::TCGETS, libc::TCGETS2] {
        let (reached, breaches) = of_a_pipe(request);
        let asks = Reach::Held { call: "ioctl", held: Held::AsksIfATerminal };
        assert!(reached.contains(&asks), "request {request:#x} was not held: {reached:#?}");
        assert!(!reported(&breaches, "not a terminal"), "request {request:#x} was refused: {breaches:#?}");
    }
    let (_, breaches) = of_a_pipe(libc::TCSETS2);
    assert!(reported(&breaches, "not a terminal"), "changing a pipe's settings passed: {breaches:#?}");
}

#[test]
fn setting_a_descriptor_to_be_read_without_waiting_is_held_whatever_it_is() {
    let probed = Probed::new("nonblocking");

    // Standard input is /dev/null.
    let (reached, _) = probed.run(&["control", &format!("{:#x}", libc::FIONBIO)]);

    assert!(reached.contains(&Reach::Held { call: "ioctl", held: Held::NoWaiting }), "it was not held: {reached:#?}");
}

#[test]
fn a_held_call_fails_the_check_for_a_program_whose_own_rules_do_not_say_it_makes_it() {
    let probed = Probed::new("held");

    let (reached, breaches) = probed.run(&["call", &libc::SYS_getpid.to_string()]);

    assert!(reached.contains(&Reach::Held { call: "getpid", held: Held::ProcessIds }), "it was not held: {reached:#?}");
    assert!(reported(&breaches, "only a program whose own rules say it makes this call"), "it passed: {breaches:#?}");
}

/// V8's threads, waiting on one another, now and then give up the processor.
#[test]
fn giving_up_the_processor_is_held() {
    let probed = Probed::new("yield");

    let (reached, _) = probed.run(&["call", &libc::SYS_sched_yield.to_string()]);

    let yields = Reach::Held { call: "sched_yield", held: Held::Yields };
    assert!(reached.contains(&yields), "it was not held: {reached:#?}");
}

#[test]
fn a_terminals_request_of_what_is_not_a_terminal_fails_the_check() {
    let probed = Probed::new("not-a-terminal");

    // Standard input is /dev/null.
    let (_, breaches) = probed.run(&["control", &format!("{:#x}", libc::TCGETS)]);

    assert!(reported(&breaches, "not a terminal"), "the request passed: {breaches:#?}");
}

/// The daemon keeps a pseudo-terminal for each thread's terminal by its controller side, which takes requests a
/// terminal's program side does not: each is held, of a controller alone.
#[test]
fn the_requests_that_keep_a_pseudo_terminal_are_held_of_its_controller_side_alone() {
    let probed = Probed::new("controller");
    let keeps = Reach::Held { call: "ioctl", held: Held::KeepsATerminal };

    for request in [libc::TIOCSPTLCK, libc::TIOCGPTN, libc::TIOCGPTPEER, libc::TIOCSWINSZ] {
        let mut asking = probe(&["control", &format!("{request:#x}")]);
        asking.stdin(controller());
        let (reached, breaches) = probed.observe(asking);
        assert!(reached.contains(&keeps), "request {request:#x} was not held: {reached:#?}");
        assert!(!reported(&breaches, "ioctl request"), "request {request:#x} was refused: {breaches:#?}");

        let (program_side, _other) = terminal();
        let mut asking = probe(&["control", &format!("{request:#x}")]);
        asking.stdin(program_side);
        let (_, breaches) = probed.observe(asking);
        assert!(reported(&breaches, "ioctl request"), "request {request:#x} of a terminal passed: {breaches:#?}");
    }
}

/// The shell of a thread's terminal starts leading a session of its own, and takes its terminal as the session's:
/// held, of a terminal alone.
#[test]
fn taking_a_terminal_as_the_sessions_own_is_held_of_a_terminal_alone() {
    let probed = Probed::new("controlling");
    let request = format!("{:#x}", libc::TIOCSCTTY);

    let (program_side, _other) = terminal();
    let mut asking = probe(&["control", &request]);
    asking.stdin(program_side);
    let (reached, breaches) = probed.observe(asking);
    let mut asking = probe(&["control", &request]);
    asking.stdin(controller());
    let (_, of_a_controller) = probed.observe(asking);

    let takes = Reach::Held { call: "ioctl", held: Held::TakesATerminal };
    assert!(reached.contains(&takes), "it was not held: {reached:#?}");
    assert!(!reported(&breaches, "ioctl request"), "it was refused: {breaches:#?}");
    assert!(reported(&of_a_controller, "not a terminal"), "it passed of a controller: {of_a_controller:#?}");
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

/// Setting a descriptor to be closed when a program starts takes it from what that program gets, and so reaches
/// nothing; clearing that would hand the descriptor on.
#[test]
fn a_descriptor_may_be_set_to_be_closed_when_a_program_starts_and_never_set_to_be_handed_on() {
    let probed = Probed::new("close-on-start");
    let command = libc::F_SETFD.to_string();

    let (reached, closed) = probed.run(&["fcntl", &command, &libc::FD_CLOEXEC.to_string()]);
    let (_, handed_on) = probed.run(&["fcntl", &command, "0"]);

    let held = Reach::Held { call: "fcntl", held: Held::ClosedOnStart };
    assert!(reached.contains(&held), "it was not held: {reached:#?}");
    assert!(!reported(&closed, "fcntl "), "setting it to be closed was refused: {closed:#?}");
    assert!(reported(&handed_on, "fcntl descriptor flags 0x0"), "setting it to be handed on passed: {handed_on:#?}");
}

#[test]
fn a_socket_may_have_only_the_sizes_of_its_buffers_set() {
    let probed = Probed::new("socket-option");
    let level = libc::SOL_SOCKET.to_string();

    for option in [libc::SO_SNDBUF, libc::SO_RCVBUF] {
        let (reached, breaches) = probed.run(&["socket-option", &level, &option.to_string()]);
        let held = Reach::Held { call: "setsockopt", held: Held::SocketBuffers };
        assert!(reached.contains(&held), "option {option} was not held: {reached:#?}");
        assert!(!reported(&breaches, "setsockopt "), "option {option} was refused: {breaches:#?}");
    }
    let (_, other_option) = probed.run(&["socket-option", &level, &libc::SO_PASSCRED.to_string()]);
    let (_, other_level) = probed.run(&["socket-option", &libc::SOL_IP.to_string(), &libc::SO_SNDBUF.to_string()]);
    let option = format!("setsockopt option {:#x}", libc::SO_PASSCRED);
    assert!(reported(&other_option, &option), "another option passed: {other_option:#?}");
    assert!(reported(&other_level, "setsockopt level 0x0"), "another level passed: {other_level:#?}");
}

/// A C library's `raise` sends the signal to the thread that calls it.
#[test]
fn a_thread_may_raise_only_a_listed_signal_and_only_at_itself() {
    let probed = Probed::new("raise");
    let term = libc::SIGTERM.to_string();

    let (reached, itself) = probed.run(&["in-thread", "raise", "self", "self", &term]);
    let (_, main) = probed.run(&["in-thread", "raise", "self", "main", &term]);
    let (_, other) = probed.run(&["raise", "1", "1", &term]);
    let (_, unlisted) = probed.run(&["raise", "self", "self", &libc::SIGUSR1.to_string()]);

    let held = Reach::Held { call: "tgkill", held: Held::SignalsItself };
    assert!(reached.contains(&held), "it was not held: {reached:#?}");
    assert!(!reported(&itself, "tgkill "), "raising it at itself was refused: {itself:#?}");
    assert!(reported(&main, "not the thread that makes the call"), "raising it at another thread passed: {main:#?}");
    assert!(reported(&other, "tgkill of thread 1 of process 1"), "raising it at process 1 passed: {other:#?}");
    let signal = format!("tgkill with signal {}", libc::SIGUSR1);
    assert!(reported(&unlisted, &signal), "an unlisted signal passed: {unlisted:#?}");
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

    let (reached, own) = probed.run(&["capabilities-of", "0"]);
    let (_, other) = probed.run(&["capabilities-of", "1"]);

    assert!(reached.contains(&Reach::Held { call: "capget", held: Held::Rights }), "it was not held: {reached:#?}");
    assert!(!reported(&own, "capget of process"), "reading its own was refused: {own:#?}");
    assert!(reported(&other, "capget of process 1"), "reading another's passed: {other:#?}");
}

/// What `call`, made by a probe with a child that leads a process group of its own, with `arguments`, reached, and
/// what of it is not allowed.
fn with_child(probed: &Probed, call: libc::c_long, arguments: &[&str]) -> (Vec<Reach>, Vec<Breach>) {
    probed.run(&[&["with-child", &call.to_string()], arguments].concat())
}

#[test]
fn signalling_is_held_and_allowed_only_to_a_child_of_its_own_or_the_group_one_leads_with_a_signal_listed() {
    let probed = Probed::new("kill");
    let (signals, hangs_up) = (Held::SignalsChildren, Held::HangsUpChildren);
    let [term, kill, hangup, go_on] =
        [libc::SIGTERM, libc::SIGKILL, libc::SIGHUP, libc::SIGCONT].map(|signal| signal.to_string());

    let sent = [
        (["group", term.as_str()], signals),
        (["group", kill.as_str()], signals),
        (["child", kill.as_str()], signals),
        (["group", hangup.as_str()], hangs_up),
        (["group", go_on.as_str()], hangs_up),
    ];
    for (arguments, held) in sent {
        let (reached, breaches) = with_child(&probed, libc::SYS_kill, &arguments);
        assert!(reached.contains(&Reach::Held { call: "kill", held }), "kill {arguments:?} was not held: {reached:#?}");
        assert!(!reported(&breaches, "kill "), "kill {arguments:?} was refused: {breaches:#?}");
    }
    let refused = [
        (["group", "10"], "kill with signal 10"),
        (["1", "15"], "kill of process 1, not a child of its own"),
        (["0", "15"], "kill of its own group, not a child of its own"),
        (["-2", "15"], "kill of group 2, not a child of its own"),
        // The group whose id has no negation an id can hold.
        (["-2147483648", "15"], "kill of group 2147483648, not a child of its own"),
    ];
    for (arguments, words) in refused {
        let (_, breaches) = with_child(&probed, libc::SYS_kill, &arguments);
        assert!(reported(&breaches, words), "kill {arguments:?} passed: {breaches:#?}");
    }
}

#[test]
fn a_descriptor_for_a_process_is_held_and_allowed_only_for_a_child_of_its_own() {
    let probed = Probed::new("pidfd");

    let (reached, own) = with_child(&probed, libc::SYS_pidfd_open, &["child", "0"]);
    let (_, other) = with_child(&probed, libc::SYS_pidfd_open, &["1", "0"]);

    let watches = Reach::Held { call: "pidfd_open", held: Held::WatchesChildren };
    assert!(reached.contains(&watches), "it was not held: {reached:#?}");
    assert!(!reported(&own, "pidfd_open of"), "its own child's was refused: {own:#?}");
    assert!(reported(&other, "pidfd_open of process 1, not a child of its own"), "another's passed: {other:#?}");
}

#[test]
fn a_process_may_make_only_itself_the_leader_of_a_new_group_of_its_own() {
    let probed = Probed::new("setpgid");

    let (reached, itself) = with_child(&probed, libc::SYS_setpgid, &["0", "0"]);
    let (_, child) = with_child(&probed, libc::SYS_setpgid, &["child", "0"]);
    let (_, joined) = with_child(&probed, libc::SYS_setpgid, &["0", "1"]);

    let leads = Reach::Held { call: "setpgid", held: Held::LeadsANewGroup };
    assert!(reached.contains(&leads), "it was not held: {reached:#?}");
    assert!(!reported(&itself, "setpgid of"), "leading a group of its own was refused: {itself:#?}");
    assert!(reported(&child, "into group 0, not itself into a new group"), "moving its child passed: {child:#?}");
    assert!(reported(&joined, "setpgid of process 0 into group 1"), "joining another group passed: {joined:#?}");
}

#[test]
fn waiting_for_a_child_is_held() {
    let probed = Probed::new("wait-for-child");

    let (reached, _) = probed.run(&["call", &libc::SYS_wait4.to_string()]);

    let waits = Reach::Held { call: "wait4", held: Held::WaitsForChildren };
    assert!(reached.contains(&waits), "it was not held: {reached:#?}");
}

/// Making itself the leader of a session of its own, as the daemon's `git` does as it starts, is held, so that a
/// program whose rules do not say it does so is refused it.
#[test]
fn leading_a_new_session_is_held() {
    let probed = Probed::new("setsid");

    let (reached, breaches) = probed.run(&["call", &libc::SYS_setsid.to_string()]);

    let leads = Reach::Held { call: "setsid", held: Held::LeadsANewSession };
    assert!(reached.contains(&leads), "it was not held: {reached:#?}");
    assert!(breached(&breaches, &leads), "the probe, whose rules do not say it leads a session, passed: {breaches:#?}");
}

/// A link the observer cannot read leaves where the path leads unknown, whatever the rules allow.
#[test]
fn a_path_through_a_link_the_observer_cannot_read_fails_the_check_as_unseen() {
    let probed = Probed::new("unread-link");
    // Process 1's working directory is a link only its own user may read.
    assert!(std::fs::read_link("/proc/1/cwd").is_err(), "the test needs a link it cannot read, so not to run as root");

    let (reached, breaches) = probed.run(&["look-at", "/proc/1/cwd/etc"]);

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

    let (reached, breaches) = probed.run(&["look-at", str(&locked.join("inside/file"))]);

    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(barred, "the test needs a directory it may not search, so not to run as root");
    let part = format!("the part at {}", locked.join("inside").display());
    let unseen = |reach: &Reach| matches!(reach, Reach::Unseen { what } if what.contains(&part));
    assert!(reached.iter().any(unseen), "the path was judged by its name: {reached:#?}");
    assert!(reported(&breaches, "cannot be seen"), "the path passed: {breaches:#?}");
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
