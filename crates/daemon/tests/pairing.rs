//! Two daemons, each a process of its own, pairing over loopback through their own sockets, as `lithium pair` asks,
//! and a client of one reaching the other's threads over a link, as `lithium --on` does. Pairing over Tailscale asks a
//! stand-in for `tailscale` on each daemon's `PATH`, which answers for loopback as the test writes.

mod client;

use client::{Client, SocketPath, temp_folder};
use lithium_protocol::machines::{
    Allowed, Linked, MachinesAnswer, MachinesHello, MachinesRequest, PairingCode, ReachableBy, Reached, Side, Ways,
};
use lithium_protocol::{ItemKind, Writer, decode, encode};
use lithiumd::REPLY;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// A daemon run as a process of this test's, at `path`, listening for other machines at `listen` if it names any.
struct Daemon<'a> {
    path: &'a SocketPath,
    child: Child,
}

impl<'a> Daemon<'a> {
    fn start(path: &'a SocketPath, listen: &str) -> Self {
        Self::start_asking(path, listen, None)
    }

    /// Starts a daemon as [`Self::start`] does, with `tailscale`, if given, the first folder on its `PATH`.
    fn start_asking(path: &'a SocketPath, listen: &str, tailscale: Option<&Path>) -> Self {
        // The test agent, which writes nothing, writes in place of the user's provider, whose program would run.
        std::fs::create_dir_all(path.state()).unwrap();
        let writer = Writer { agent: "test".to_owned(), model: None, options: Default::default() };
        std::fs::write(path.state().join("writer.json"), serde_json::to_vec(&writer).unwrap()).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_lithiumd"));
        if let Some(tailscale) = tailscale {
            let rest = std::env::var_os("PATH").unwrap_or_default();
            command.env(
                "PATH",
                std::env::join_paths(std::iter::once(tailscale.to_owned()).chain(std::env::split_paths(&rest)))
                    .unwrap(),
            );
        }
        let child = command
            .env("LITHIUM_HOME", path.home())
            .env("LITHIUM_SOCKET", &path.0)
            .env("LITHIUM_LISTEN", listen)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Self { path, child }
    }

    /// Asks the daemon `request` on a connection of its own, as `lithium pair` does.
    fn ask(&self, request: &MachinesRequest) -> MachinesAnswer {
        let began = Instant::now();
        let stream = loop {
            match UnixStream::connect(&self.path.0) {
                Ok(stream) => break stream,
                Err(_) if began.elapsed() < Duration::from_secs(10) => std::thread::sleep(Duration::from_millis(5)),
                Err(error) => panic!("the daemon did not listen: {error}"),
            }
        };
        stream.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
        lines.next().unwrap().unwrap();
        (&stream).write_all(&[encode(&MachinesHello::current()), encode(request)].concat()).unwrap();
        assert_eq!(decode::<MachinesHello>(&lines.next().unwrap().unwrap()).unwrap(), MachinesHello::current());
        decode(&lines.next().unwrap().unwrap()).unwrap()
    }

    /// Each machine the daemon is linked with, as `lithium pair --list` asks, each allowed as one that has held no
    /// link, so that a list is told from another by what is linked alone.
    fn linked(&self) -> Vec<Linked> {
        match self.ask(&MachinesRequest::List) {
            MachinesAnswer::Machines { machines, .. } => {
                let unlinked = |allowed: Allowed| only_allowed(&allowed.name);
                machines.into_iter().map(|linked| Linked { allowed: linked.allowed.map(unlinked), ..linked }).collect()
            }
            other => panic!("no list: {other:?}"),
        }
    }

    /// Stops the daemon as a signal does, and returns what it wrote to its log.
    fn stop(mut self) -> String {
        // SAFETY: kill takes integers and touches no memory, and the daemon is this test's child, not yet reaped.
        unsafe { libc::kill(self.child.id() as libc::pid_t, libc::SIGTERM) };
        assert!(self.child.wait().unwrap().success());
        let mut log = String::new();
        self.child.stderr.take().unwrap().read_to_string(&mut log).unwrap();
        log
    }
}

impl Drop for Daemon<'_> {
    fn drop(&mut self) {
        // Only a daemon a failed test left running.
        if self.child.try_wait().unwrap().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// A code the target made for `name`, and where the target listens, once it does.
fn code_for(target: &Daemon, name: &str) -> (PairingCode, SocketAddr) {
    let began = Instant::now();
    loop {
        match target.ask(&MachinesRequest::Allow { name: name.to_owned() }) {
            MachinesAnswer::Code { code, listening, .. } if !listening.is_empty() => return (code, listening[0]),
            MachinesAnswer::Code { .. } if began.elapsed() < Duration::from_secs(10) => {
                std::thread::sleep(Duration::from_millis(5));
            }
            other => panic!("no code from a listening daemon: {other:?}"),
        }
    }
}

/// The private key in the key file of the daemon at `path`, as the file writes it.
fn private_key(path: &SocketPath) -> String {
    let file = std::fs::read_to_string(path.state().join("machines/key")).unwrap();
    let file: serde_json::Value = serde_json::from_str(&file).unwrap();
    file["private"].as_str().unwrap().to_owned()
}

#[test]
fn neither_daemon_logs_a_code_or_a_key_as_they_pair() {
    let (target_path, caller_path) = (SocketPath::new(), SocketPath::new());
    let (target, caller) = (Daemon::start(&target_path, "127.0.0.1:0"), Daemon::start(&caller_path, ""));
    let (code, address) = code_for(&target, "Framework");
    let wrong = PairingCode::from_bytes([7; 16]);

    let pair = |name: &str, code: &PairingCode| {
        caller.ask(&MachinesRequest::Pair { name: name.to_owned(), address, code: code.clone() })
    };
    assert!(matches!(pair("Elsewhere", &wrong), MachinesAnswer::Refused { .. }));
    assert_eq!(pair("Mac mini", &code), MachinesAnswer::Done);
    assert_eq!(caller.linked(), [reaching("Mac mini", address, None)]);
    assert_eq!(target.linked(), [reached_by("Framework")]);
    let logs = [target.stop(), caller.stop()].join("\n");

    let plain = String::from_utf8(encode(&code)).unwrap().trim().trim_matches('"').to_owned();
    let secrets =
        [code.written(), plain.clone(), plain.to_lowercase(), private_key(&target_path), private_key(&caller_path)];
    for secret in secrets {
        assert!(!logs.contains(&secret), "a daemon logged a secret:\n{logs}");
    }
}

/// A machine this one reaches as `name` at `address`, allowed under `allowed`, if it reaches this one too.
fn reaching(name: &str, address: SocketAddr, allowed: Option<&str>) -> Linked {
    let reaches = Some(Reached { name: name.to_owned(), addresses: vec![address], off: false, agent_link: false });
    Linked { reaches, allowed: allowed.map(only_allowed) }
}

/// A machine that reaches this one, allowed under `name`, and is not reached by it.
fn reached_by(name: &str) -> Linked {
    Linked { reaches: None, allowed: Some(only_allowed(name)) }
}

/// A machine allowed as `name` that has held no link to this one.
fn only_allowed(name: &str) -> Allowed {
    Allowed { name: name.to_owned(), connected: false, last_connected: None }
}

/// A target listening on loopback and a caller that reaches it as "Mac mini", the target allowing it as "Framework".
fn paired<'a>(target_path: &'a SocketPath, caller_path: &'a SocketPath) -> (Daemon<'a>, Daemon<'a>) {
    let (target, caller) = (Daemon::start(target_path, "127.0.0.1:0"), Daemon::start(caller_path, ""));
    let (code, address) = code_for(&target, "Framework");
    let pair = MachinesRequest::Pair { name: "Mac mini".to_owned(), address, code };
    assert_eq!(caller.ask(&pair), MachinesAnswer::Done);
    (target, caller)
}

/// The thread files in the state directory of the daemon at `path`.
fn thread_files(path: &SocketPath) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(path.state().join("threads")) else { return Vec::new() };
    entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect()
}

#[tokio::test]
async fn a_thread_started_over_a_link_runs_on_the_far_machine_and_is_kept_only_there() {
    let (target_path, caller_path) = (SocketPath::new(), SocketPath::new());
    let (_target, _caller) = paired(&target_path, &caller_path);
    let mut client = Client::join_on(&caller_path.0, "Mac mini").await;

    let mut thread = client.start("test", &temp_folder()).await;
    client.exchange(&mut thread, "hello there").await;

    let reply = thread.items.iter().find(|item| item.kind == ItemKind::AssistantText).map(|item| item.text.as_str());
    assert_eq!(reply, Some(REPLY));
    assert_eq!(thread_files(&target_path).len(), 1);
    assert!(thread_files(&caller_path).is_empty());
}

#[tokio::test]
async fn a_machine_forgotten_loses_its_link_and_is_refused_another() {
    let (target_path, caller_path) = (SocketPath::new(), SocketPath::new());
    let (target, _caller) = paired(&target_path, &caller_path);
    let mut linked = Client::join_on(&caller_path.0, "Mac mini").await;

    let forget = MachinesRequest::Forget { name: "Framework".to_owned(), side: Side::Allowed, both_ways: false };
    assert_eq!(target.ask(&forget), MachinesAnswer::Done);

    assert_eq!(linked.line().await, None);
    let (_, answer) = Client::link(&caller_path.0, "Mac mini").await;
    assert!(matches!(answer, MachinesAnswer::Refused { .. }), "{answer:?}");
}

/// How the daemon says the links of the one machine it allows stand.
fn allowed(daemon: &Daemon) -> Allowed {
    match daemon.ask(&MachinesRequest::List) {
        MachinesAnswer::Machines { machines, .. } => machines.into_iter().find_map(|linked| linked.allowed).unwrap(),
        other => panic!("no list: {other:?}"),
    }
}

/// When a machine last connected is kept with its pairing: a daemon started again still tells it, of a machine that
/// has not connected since, and a machine forgotten and paired again has never connected.
#[tokio::test]
async fn when_a_machine_last_connected_is_told_by_a_daemon_started_again_and_goes_with_its_pairing() {
    let (target_path, caller_path) = (SocketPath::new(), SocketPath::new());
    let (target, caller) = paired(&target_path, &caller_path);

    let link = Client::join_on(&caller_path.0, "Mac mini").await;
    let connected = allowed(&target);
    drop(link);
    target.stop();
    let target = Daemon::start(&target_path, "127.0.0.1:0");
    let started_again = allowed(&target);
    let forget = |name: &str, side| MachinesRequest::Forget { name: name.to_owned(), side, both_ways: false };
    assert_eq!(target.ask(&forget("Framework", Side::Allowed)), MachinesAnswer::Done);
    assert_eq!(caller.ask(&forget("Mac mini", Side::Reaches)), MachinesAnswer::Done);
    let (code, address) = code_for(&target, "Framework");
    let pair = MachinesRequest::Pair { name: "Mac mini".to_owned(), address, code };
    assert_eq!(caller.ask(&pair), MachinesAnswer::Done);
    let paired_again = allowed(&target);

    assert!(connected.connected && connected.last_connected.is_some(), "{connected:?}");
    assert_eq!(started_again, Allowed { connected: false, ..connected });
    assert_eq!(paired_again, only_allowed("Framework"));
}

/// A machine switched off stays kept and is linked to by nothing of this machine's, its daemon started again
/// included, until it is switched on, when it links with nothing paired anew.
#[tokio::test]
async fn a_machine_switched_off_is_kept_and_not_linked_to_though_its_daemon_starts_again_until_it_is_switched_on() {
    let (target_path, caller_path) = (SocketPath::new(), SocketPath::new());
    let (_target, caller) = paired(&target_path, &caller_path);
    let switch = |caller: &Daemon, on| caller.ask(&MachinesRequest::Switch { name: "Mac mini".to_owned(), on });

    let switched = MachinesAnswer::Switched { told: 0, not_told: 0 };
    assert_eq!(switch(&caller, false), switched);
    caller.stop();
    let caller = Daemon::start(&caller_path, "");
    let kept = caller.linked();
    let (_, off) = Client::link(&caller_path.0, "Mac mini").await;
    assert_eq!(switch(&caller, true), switched);
    let (_, on) = Client::link(&caller_path.0, "Mac mini").await;

    assert_eq!(kept.iter().map(|linked| (linked.name(), linked.is_off())).collect::<Vec<_>>(), [("Mac mini", true)]);
    assert!(matches!(off, MachinesAnswer::Refused { .. }), "{off:?}");
    assert_eq!(on, MachinesAnswer::Done);
}

/// A code revoked pairs no machine, and leaves another code of the same daemon good.
#[test]
fn a_code_revoked_pairs_no_machine_and_another_code_still_does() {
    let (target_path, caller_path) = (SocketPath::new(), SocketPath::new());
    let (target, caller) = (Daemon::start(&target_path, "127.0.0.1:0"), Daemon::start(&caller_path, ""));
    let address = listening(&target);
    let code_for = |name: &str| match target.ask(&MachinesRequest::Allow { name: name.to_owned() }) {
        MachinesAnswer::Code { id, code, .. } => (id, code),
        other => panic!("no code: {other:?}"),
    };
    let ((revoked, taken_back), (_, good)) = (code_for("Framework"), code_for("Elsewhere"));
    let pair = |code| caller.ask(&MachinesRequest::Pair { name: "Mac mini".to_owned(), address, code });

    assert_eq!(target.ask(&MachinesRequest::Revoke { code: revoked }), MachinesAnswer::Done);
    let with_revoked = pair(taken_back);
    let with_good = pair(good);

    assert!(matches!(with_revoked, MachinesAnswer::Refused { .. }), "{with_revoked:?}");
    assert_eq!(with_good, MachinesAnswer::Done);
    assert_eq!(target.linked(), [reached_by("Elsewhere")]);
}

/// A stand-in for this machine's `tailscale`, in a folder beside the socket at `path`, saying that this machine is
/// `own`, signed in as `user`, if any, that its tailnet holds `peers`, each a name, a user, and whether it is tagged,
/// and, asked who is at a TCP connection from loopback, as [`whois`] last wrote. Every device's address is loopback's,
/// where the daemons listen.
fn tailscale(path: &SocketPath, own: &str, user: Option<i64>, peers: &[(&str, i64, bool)]) -> PathBuf {
    let folder = path.0.parent().unwrap().join("tailscale");
    std::fs::create_dir_all(&folder).unwrap();
    let device = |name: &str, user: Option<i64>, tagged: bool| {
        let tags = if tagged { serde_json::json!(["tag:server"]) } else { serde_json::Value::Null };
        let mut device = serde_json::json!({
            "DNSName": format!("{name}.example-tailnet.ts.net."), "HostName": name,
            "TailscaleIPs": ["127.0.0.1", "fd7a:115c:a1e0::1"], "Online": true, "Tags": tags,
        });
        if let Some(user) = user {
            device["UserID"] = user.into();
        }
        device
    };
    let peers: serde_json::Map<_, _> = peers
        .iter()
        .map(|(name, user, tagged)| (format!("nodekey:{name}"), device(name, Some(*user), *tagged)))
        .collect();
    let status = serde_json::json!({ "BackendState": "Running", "Self": device(own, user, false), "Peer": peers });
    std::fs::write(folder.join("status.json"), status.to_string()).unwrap();
    std::fs::write(folder.join("whois.json"), "").unwrap();
    let script = "#!/bin/sh\nhere=$(dirname \"$0\")\ncase $* in\nstatus\\ --json) cat \"$here/status.json\" ;;\n\
                  'whois --proto tcp --json 127.0.0.1:'[0-9]*) [ -s \"$here/whois.json\" ] && cat \"$here/whois.json\" \\\n\
                  || { echo 'peer not found' >&2; exit 1; } ;;\n*) echo 'peer not found' >&2; exit 1 ;;\nesac\n";
    std::fs::write(folder.join("tailscale"), script).unwrap();
    std::fs::set_permissions(folder.join("tailscale"), std::fs::Permissions::from_mode(0o755)).unwrap();
    folder
}

/// Has the stand-in in `folder` say that whoever connects is the device `name`, signed in as `user`, if any.
fn whois(folder: &Path, name: &str, user: Option<i64>) {
    let mut node = serde_json::json!({
        "Node": { "Name": format!("{name}.example-tailnet.ts.net."), "Addresses": ["127.0.0.1/32"] },
    });
    if let Some(user) = user {
        node["Node"]["User"] = user.into();
        node["UserProfile"] = serde_json::json!({ "ID": user });
    }
    std::fs::write(folder.join("whois.json"), node.to_string()).unwrap();
}

/// Where the daemon listens, as `lithium pair --allow` says, which makes a code no machine is given.
fn listening(daemon: &Daemon) -> SocketAddr {
    code_for(daemon, "nobody").1
}

/// A machine is linked to another with no code only on the word of the other's own Tailscale that the connection
/// comes from a device of its own user: from another user's, or where Tailscale names no user, the pairing is refused
/// and neither machine keeps anything; from its own user's, each keeps the other, by the name its own Tailscale gives
/// it, only the ways asked, and links.
#[tokio::test]
async fn a_pairing_over_tailscale_from_another_users_device_is_refused_and_from_ones_own_links_the_ways_asked() {
    let (target_path, caller_path) = (SocketPath::new(), SocketPath::new());
    let target_tailscale = tailscale(&target_path, "framework", Some(1), &[("mac-mini", 1, false)]);
    let caller_tailscale = tailscale(&caller_path, "mac-mini", Some(1), &[("framework", 1, false)]);
    let target = Daemon::start_asking(&target_path, "127.0.0.1:0", Some(&target_tailscale));
    let caller = Daemon::start_asking(&caller_path, "127.0.0.1:0", Some(&caller_tailscale));
    let (target_at, caller_at) = (listening(&target), listening(&caller));
    let pair = |ways| MachinesRequest::PairTailnet {
        device: "framework".to_owned(),
        name: None,
        port: Some(target_at.port()),
        ways,
        known: None,
    };

    // Another user's device, and a device and a machine of no user Tailscale names, which are not one user's.
    for (own, user) in [(Some(1), Some(2)), (None, None)] {
        tailscale(&target_path, "framework", own, &[("mac-mini", 1, false)]);
        whois(&target_tailscale, "mac-mini", user);
        let refused = caller.ask(&pair(Ways::Both));

        assert!(matches!(refused, MachinesAnswer::Refused { .. }), "{own:?} took {user:?}: {refused:?}");
        assert_eq!((caller.linked(), target.linked()), (Vec::new(), Vec::new()), "{own:?} took {user:?}");
    }

    tailscale(&target_path, "framework", Some(1), &[("mac-mini", 1, false)]);
    whois(&target_tailscale, "mac-mini", Some(1));
    let paired = MachinesAnswer::Paired { name: "framework".to_owned(), address: target_at };
    assert_eq!(caller.ask(&pair(Ways::There)), paired);
    assert_eq!(caller.linked(), [reaching("framework", target_at, None)]);
    assert_eq!(target.linked(), [reached_by("mac-mini")]);
    let forget = |name: &str, side| MachinesRequest::Forget { name: name.to_owned(), side, both_ways: true };
    assert_eq!(caller.ask(&forget("framework", Side::Reaches)), MachinesAnswer::Done);
    assert_eq!(target.ask(&forget("mac-mini", Side::Allowed)), MachinesAnswer::Done);
    assert_eq!(caller.ask(&pair(Ways::Back)), paired);
    assert_eq!(caller.linked(), [reached_by("framework")]);
    assert_eq!(target.linked(), [reaching("mac-mini", caller_at, None)]);
    assert_eq!(caller.ask(&pair(Ways::There)), paired);

    assert_eq!(caller.linked(), [reaching("framework", target_at, Some("framework"))]);
    assert_eq!(target.linked(), [reaching("mac-mini", caller_at, Some("mac-mini"))]);
    for (from, to) in [(&caller_path, "framework"), (&target_path, "mac-mini")] {
        let (_, linked) = Client::link(&from.0, to).await;
        assert_eq!(linked, MachinesAnswer::Done, "no link to {to}");
    }
}

/// A machine set to be reached by code only takes no pairing with no code, from a device of its own Tailscale user,
/// and keeps nothing of it, while a pairing by code goes on; set to be reached by nobody, it stops listening at once,
/// the link another machine holds to it ends, that machine reaches it no more, and nothing does once it is started
/// again with the place to listen it was started with.
#[tokio::test]
async fn a_machine_set_to_be_reached_by_nobody_is_reached_by_none_though_started_again_to_listen() {
    let (target_path, caller_path) = (SocketPath::new(), SocketPath::new());
    let target_tailscale = tailscale(&target_path, "framework", Some(1), &[("mac-mini", 1, false)]);
    let caller_tailscale = tailscale(&caller_path, "mac-mini", Some(1), &[("framework", 1, false)]);
    whois(&target_tailscale, "mac-mini", Some(1));
    let address = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let listen = address.to_string();
    let target = Daemon::start_asking(&target_path, &listen, Some(&target_tailscale));
    let caller = Daemon::start_asking(&caller_path, "", Some(&caller_tailscale));
    let set = |target: &Daemon, by| target.ask(&MachinesRequest::SetReachability { by });
    let nowhere = MachinesAnswer::Reachability { by: ReachableBy::Nobody, listening: Vec::new() };

    let code_only = MachinesAnswer::Reachability { by: ReachableBy::Code, listening: vec![address] };
    assert_eq!(set(&target, ReachableBy::Code), code_only);
    let pair = MachinesRequest::PairTailnet {
        device: "framework".to_owned(),
        name: None,
        port: Some(address.port()),
        ways: Ways::There,
        known: None,
    };
    assert!(matches!(caller.ask(&pair), MachinesAnswer::Refused { .. }));
    let nothing = MachinesAnswer::Machines { machines: Vec::new(), codes: Vec::new() };
    assert_eq!((caller.ask(&MachinesRequest::List), target.ask(&MachinesRequest::List)), (nothing.clone(), nothing));
    let (code, _) = code_for(&target, "Framework");
    let pair = MachinesRequest::Pair { name: "Mac mini".to_owned(), address, code };
    assert_eq!(caller.ask(&pair), MachinesAnswer::Done);
    let mut linked = Client::join_on(&caller_path.0, "Mac mini").await;

    assert_eq!(set(&target, ReachableBy::Nobody), nowhere);
    assert_eq!(linked.line().await, None);
    assert!(TcpStream::connect(address).is_err());
    let (_, answer) = Client::link(&caller_path.0, "Mac mini").await;
    assert!(matches!(answer, MachinesAnswer::Unreachable { .. }), "{answer:?}");

    target.stop();
    let target = Daemon::start_asking(&target_path, &listen, Some(&target_tailscale));
    assert_eq!(target.ask(&MachinesRequest::Reachability), nowhere);
    assert!(TcpStream::connect(address).is_err());
}
