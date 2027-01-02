//! Each daemon is a process of its own. Pairing over Tailscale asks a stand-in for `tailscale` on each daemon's `PATH`,
//! which answers for loopback as the test writes.

use crate::client::{Client, SocketPath, temp_folder};
use lithium_protocol::machines::{
    Availability, MachineAccess, MachinesAnswer, MachinesHello, MachinesRequest, Member, PairingCode, PairingGoal,
    PairingPlan, PairingRequest, ReachableBy, WorkSwitches,
};
use lithium_protocol::request::{EditProject, ProjectChange};
use lithium_protocol::{Defaults, ItemKind, Project, ProjectAction, RuntimeMode, Writer, decode, encode, request};
use lithiumd::REPLY;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Daemon<'a> {
    path: &'a SocketPath,
    child: Child,
}

impl<'a> Daemon<'a> {
    fn start(path: &'a SocketPath, listen: &str) -> Self {
        Self::start_asking(path, listen, None)
    }

    fn start_asking(path: &'a SocketPath, listen: &str, tailscale: Option<&Path>) -> Self {
        // The test agent writes titles in place of the user's provider, whose program would otherwise run.
        std::fs::create_dir_all(path.state()).unwrap();
        let writer = Writer { agent: "test".to_owned(), model: None, options: Default::default() };
        std::fs::write(path.state().join("writer.json"), serde_json::to_vec(&writer).unwrap()).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_lithiumd"));
        lithium_testing::stoppable(&mut command);
        path.set_daemon_paths(&mut command);
        let rest = path.without_providers();
        command.env(
            "PATH",
            std::env::join_paths(tailscale.map(Path::to_owned).into_iter().chain(std::env::split_paths(&rest)))
                .unwrap(),
        );
        let child = command
            .env("HOME", path.home())
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CODEX_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .env("LITHIUM_SERVICE", "lithium-test")
            .env("LITHIUM_LISTEN", listen)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Self { path, child }
    }

    fn ask(&self, request: &MachinesRequest) -> MachinesAnswer {
        self.answers(request)()
    }

    fn answers(&self, request: &MachinesRequest) -> impl FnMut() -> MachinesAnswer + use<> {
        let began = Instant::now();
        let stream = loop {
            #[cfg(unix)]
            let connected = std::os::unix::net::UnixStream::connect(&self.path.0);
            #[cfg(windows)]
            let connected = std::fs::OpenOptions::new().read(true).write(true).open(&self.path.0);
            match connected {
                Ok(stream) => break stream,
                Err(_) if began.elapsed() < Duration::from_secs(10) => std::thread::sleep(Duration::from_millis(5)),
                Err(error) => panic!("the daemon did not listen: {error}"),
            }
        };
        #[cfg(unix)]
        stream.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
        lines.next().unwrap().unwrap();
        (&stream).write_all(&[encode(&MachinesHello::current()), encode(request)].concat()).unwrap();
        assert_eq!(decode::<MachinesHello>(&lines.next().unwrap().unwrap()).unwrap(), MachinesHello::current());
        move || decode(&lines.next().unwrap().unwrap()).unwrap()
    }

    fn requests(&self) -> Vec<PairingRequest> {
        match self.ask(&MachinesRequest::List) {
            MachinesAnswer::Machines { pairing_requests, .. } => pairing_requests,
            _ => panic!("no list"),
        }
    }

    fn listed(&self) -> Vec<Member> {
        match self.ask(&MachinesRequest::List) {
            MachinesAnswer::Machines { members, .. } => members,
            other => panic!("no list: {other:?}"),
        }
    }

    /// Each as one that has held no link, so that lists are compared by what is kept alone.
    fn members(&self) -> Vec<Member> {
        self.listed().into_iter().map(|listed| member(&listed.name, &listed.addresses)).collect()
    }

    fn member(&self, name: &str) -> Member {
        self.listed().into_iter().find(|listed| listed.name == name).unwrap()
    }

    fn stop(mut self) -> String {
        lithium_testing::stop(&self.child);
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

fn code_for(target: &Daemon, name: &str) -> (PairingCode, SocketAddr) {
    invite(target, name, MachineAccess::Full(WorkSwitches::BOTH))
}

fn invite(target: &Daemon, name: &str, access: MachineAccess) -> (PairingCode, SocketAddr) {
    match target.ask(&MachinesRequest::Allow { name: name.to_owned(), access }) {
        MachinesAnswer::Code { code, listening, .. } if !listening.is_empty() => (code, listening[0]),
        other => panic!("no code from a listening daemon: {other:?}"),
    }
}

fn reviewed_with_both_work_switches_off(laptop: &Daemon, through: &Daemon, goal: PairingGoal) -> MachinesRequest {
    let (code, address) = invite(through, "Laptop", MachineAccess::Full(WorkSwitches::NEITHER));
    let inspect =
        MachinesRequest::InspectPairing { name: "Desk".into(), address, alternates: vec![], code: code.clone() };
    let MachinesAnswer::Preview { preview } = laptop.ask(&inspect) else { panic!("no preview") };
    let plan = PairingPlan {
        preview: *preview,
        access: MachineAccess::Full(WorkSwitches::NEITHER),
        invitee: MachineAccess::Limited,
        goal,
        code: Some(code),
        lan: false,
    };
    MachinesRequest::ConfirmPairing { plan: Box::new(plan) }
}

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
        caller.ask(&MachinesRequest::Pair {
            access: None,
            name: name.to_owned(),
            address,
            alternates: vec![],
            code: code.clone(),
        })
    };
    assert!(matches!(pair("Elsewhere", &wrong), MachinesAnswer::Refused { .. }));
    assert_eq!(pair("Mac mini", &code), MachinesAnswer::Done);
    assert_eq!(caller.members(), [member("Mac mini", &[address])]);
    assert_eq!(target.members(), [member("Framework", &[])]);
    let logs = [target.stop(), caller.stop()].join("\n");

    let plain = String::from_utf8(encode(&code)).unwrap().trim().trim_matches('"').to_owned();
    let secrets =
        [code.written(), plain.clone(), plain.to_lowercase(), private_key(&target_path), private_key(&caller_path)];
    for secret in secrets {
        assert!(!logs.contains(&secret), "a daemon logged a secret:\n{logs}");
    }
}

fn member(name: &str, addresses: &[SocketAddr]) -> Member {
    let addresses = addresses.to_vec();
    Member {
        name: name.to_owned(),
        addresses,
        access: MachineAccess::Full(WorkSwitches::BOTH),
        off: false,
        connected: false,
        other_links: Some(Vec::new()),
        last_connected: None,
    }
}

/// Asks again, since what one member changes reaches the others as they exchange, after the request that changed it is
/// answered.
fn until(what: &str, holds: impl Fn() -> bool) {
    let began = Instant::now();
    while !holds() {
        assert!(began.elapsed() < Duration::from_secs(60), "never {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn paired<'a>(target_path: &'a SocketPath, caller_path: &'a SocketPath) -> (Daemon<'a>, Daemon<'a>) {
    let (target, caller) = (Daemon::start(target_path, "127.0.0.1:0"), Daemon::start(caller_path, ""));
    let (code, address) = code_for(&target, "Framework");
    let pair = MachinesRequest::Pair { access: None, name: "Mac mini".to_owned(), address, alternates: vec![], code };
    assert_eq!(caller.ask(&pair), MachinesAnswer::Done);
    (target, caller)
}

#[test]
fn a_direct_join_requires_the_access_in_the_invitation_to_match_the_request() {
    let (target_path, caller_path) = (SocketPath::new(), SocketPath::new());
    let (target, caller) = (Daemon::start(&target_path, "127.0.0.1:0"), Daemon::start(&caller_path, ""));
    let join = |allowed| {
        let (code, address) = invite(&target, "Laptop", allowed);
        caller.ask(&MachinesRequest::Pair {
            name: "Hub".into(),
            access: Some(MachineAccess::Limited),
            address,
            alternates: vec![],
            code,
        })
    };
    assert!(matches!(join(MachineAccess::Full(WorkSwitches::BOTH)), MachinesAnswer::Refused { .. }));
    assert!(target.members().is_empty() && caller.members().is_empty());
    assert_eq!(join(MachineAccess::Limited), MachinesAnswer::Done);
    assert_eq!(target.member("Laptop").access, MachineAccess::Limited);
}

#[test]
fn a_pairing_dials_each_address_in_turn_until_one_pairs() {
    let (target_path, caller_path) = (SocketPath::new(), SocketPath::new());
    let (target, caller) = (Daemon::start(&target_path, "127.0.0.1:0"), Daemon::start(&caller_path, ""));
    let (code, address) = code_for(&target, "Framework");
    let unheard = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let pair = MachinesRequest::Pair {
        access: None,
        name: "Mac mini".to_owned(),
        address: unheard,
        alternates: vec![address],
        code,
    };
    assert_eq!(caller.ask(&pair), MachinesAnswer::Done);
}

/// Windows starts its own `schtasks.exe` before any stand-in.
#[cfg(unix)]
#[test]
fn disabling_startup_remotely_preserves_the_service_and_never_stops_work() {
    let (target, caller) = (SocketPath::new(), SocketPath::new());
    let (manager, file, response) = if cfg!(target_os = "macos") {
        (
            "launchctl",
            "Library/LaunchAgents/lithium-test.plist",
            "disabled services = {\n \"lithium-test\" => disabled\n}",
        )
    } else {
        ("systemctl", ".config/systemd/user/lithium-test.service", "disabled")
    };
    for path in [&target, &caller] {
        let programs = path.without_providers();
        let script = format!("#!/bin/sh\necho \"$@\" >> \"$HOME/requests\"\necho '{response}'\n");
        lithium_testing::program(&std::env::split_paths(&programs).next().unwrap(), manager, &script);
    }
    let file = target.home().join(file);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "existing settings").unwrap();
    let (managed, managing) = paired(&target, &caller);
    managed.ask(&MachinesRequest::SetAccess { machine: None, access: MachineAccess::Full(WorkSwitches::NEITHER) });
    let off = MachinesRequest::Startup { machine: Some("Mac mini".into()), enabled: Some(false) };
    assert!(matches!(managing.ask(&off), MachinesAnswer::Startup { enabled: false, .. }));
    let requests = std::fs::read_to_string(target.home().join("requests")).unwrap();
    assert!(requests.split_whitespace().any(|word| word == "disable"));
    assert!(
        !requests.split_whitespace().any(|word| matches!(word, "stop" | "restart" | "bootout" | "kickstart" | "--now"))
    );
    assert_eq!(std::fs::read_to_string(file).unwrap(), "existing settings");
    assert!(!caller.home().join("requests").exists());
}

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

    assert_eq!(target.ask(&MachinesRequest::Forget { name: "Framework".to_owned() }), MachinesAnswer::Done);

    assert_eq!(linked.line().await, None);
    let (_, answer) = Client::link(&caller_path.0, "Mac mini").await;
    assert!(matches!(answer, MachinesAnswer::Refused { .. }), "{answer:?}");
}

// A client's pipe closes on Windows only once the runtime is free to finish the read it had under way.
#[tokio::test(flavor = "multi_thread")]
async fn a_machine_that_runs_no_work_is_online_through_another_member_until_its_last_link_ends() {
    let [desk_path, laptop_path, viewer_path] = [SocketPath::new(), SocketPath::new(), SocketPath::new()];
    let desk = Daemon::start(&desk_path, "127.0.0.1:0");
    let laptop = Daemon::start(&laptop_path, "");
    let viewer = Daemon::start(&viewer_path, "");
    let pair = |caller: &Daemon, name: &str, alias: &str| {
        let (code, address) = code_for(&desk, name);
        assert_eq!(
            caller.ask(&MachinesRequest::Pair {
                access: None,
                name: alias.to_owned(),
                address,
                alternates: vec![],
                code
            }),
            MachinesAnswer::Done
        );
    };
    pair(&viewer, "Viewer", "Desk");
    let observer = Client::join_on(&viewer_path.0, "Desk").await;
    pair(&laptop, "Laptop", "Server");
    until("the viewer learns of the new member", || viewer.listed().iter().any(|m| m.name == "Laptop"));
    laptop.ask(&MachinesRequest::SetAccess { machine: None, access: MachineAccess::Full(WorkSwitches::NEITHER) });
    let first = Client::join_on(&laptop_path.0, "Server").await;
    let second = Client::join_on(&laptop_path.0, "Server").await;
    until("the viewer sees the new controller through the desk", || {
        viewer.listed().iter().any(|m| {
            m.name == "Laptop"
                && m.access == MachineAccess::Full(WorkSwitches::NEITHER)
                && m.other_links == Some(vec!["Desk".to_owned()])
        })
    });
    drop(first);
    let seen = viewer.member("Laptop");
    assert_eq!(seen.availability(), Availability::Online);
    assert!(!seen.connected && seen.last_connected.is_none());
    drop(second);
    laptop.stop();
    until("the desk reports no laptop link", || viewer.member("Laptop").availability() == Availability::Offline);
    let _reconnected = Daemon::start(&laptop_path, "");
    until("the laptop is back", || viewer.member("Laptop").availability() == Availability::Online);
    drop(observer);
    desk.stop();
    until("the viewer has lost its only witness", || viewer.member("Laptop").availability() == Availability::Unknown);
}

#[tokio::test]
async fn when_a_machine_last_connected_is_told_by_a_daemon_started_again_and_goes_with_its_pairing() {
    let (target_path, caller_path) = (SocketPath::new(), SocketPath::new());
    let (target, caller) = paired(&target_path, &caller_path);

    let link = Client::join_on(&caller_path.0, "Mac mini").await;
    let connected = target.member("Framework");
    drop(link);
    let address = caller.member("Mac mini").addresses[0].to_string();
    caller.stop();
    target.stop();
    let target = Daemon::start(&target_path, &address);
    let started_again = target.member("Framework");
    let forget = |name: &str| MachinesRequest::Forget { name: name.to_owned() };
    assert_eq!(target.ask(&forget("Framework")), MachinesAnswer::Done);
    let caller = Daemon::start(&caller_path, "");
    until("the member learns it was removed", || caller.members().is_empty());
    let (code, address) = code_for(&target, "Framework");
    let pair = MachinesRequest::Pair { access: None, name: "Mac mini".to_owned(), address, alternates: vec![], code };
    assert_eq!(caller.ask(&pair), MachinesAnswer::Done);
    let paired_again = target.member("Framework");

    assert!(connected.connected && connected.last_connected.is_some(), "{connected:?}");
    assert_eq!(started_again, Member { connected: false, ..connected.clone() });
    assert_eq!(paired_again.name, connected.name);
    assert!(paired_again.connected || paired_again.last_connected.is_none());
}

#[cfg(unix)]
#[test]
fn uninstalling_takes_the_machine_out_of_its_group_and_keeps_its_threads() {
    let (hub_path, laptop_path) = (SocketPath::new(), SocketPath::new());
    let (hub, laptop) = paired(&hub_path, &laptop_path);
    laptop.stop();
    let thread = laptop_path.state().join("threads/kept");
    std::fs::write(&thread, "saved conversation").unwrap();

    crate::uninstall::uninstall(&laptop_path.home(), &laptop_path.0, &[]);

    assert_eq!(hub.members(), []);
    assert_eq!(std::fs::read_to_string(thread).unwrap(), "saved conversation");
}

#[tokio::test]
async fn a_machine_switched_off_is_kept_and_not_linked_to_though_its_daemon_starts_again_until_it_is_switched_on() {
    let (target_path, caller_path) = (SocketPath::new(), SocketPath::new());
    let (_target, caller) = paired(&target_path, &caller_path);
    let switch = |caller: &Daemon, on| caller.ask(&MachinesRequest::Switch { name: "Mac mini".to_owned(), on });

    let switched = MachinesAnswer::Switched { told: 0, not_told: 0 };
    assert_eq!(switch(&caller, false), switched);
    caller.stop();
    let caller = Daemon::start(&caller_path, "");
    let kept = caller.listed();
    let (_, off) = Client::link(&caller_path.0, "Mac mini").await;
    assert_eq!(switch(&caller, true), switched);
    let (_, on) = Client::link(&caller_path.0, "Mac mini").await;

    assert_eq!(kept.iter().map(|kept| (kept.name.as_str(), kept.off)).collect::<Vec<_>>(), [("Mac mini", true)]);
    assert!(matches!(off, MachinesAnswer::Refused { .. }), "{off:?}");
    assert_eq!(on, MachinesAnswer::Done);
}

#[test]
fn a_code_revoked_pairs_no_machine_and_another_code_still_does() {
    let (target_path, caller_path) = (SocketPath::new(), SocketPath::new());
    let (target, caller) = (Daemon::start(&target_path, "127.0.0.1:0"), Daemon::start(&caller_path, ""));
    let address = listening(&target);
    let code_for = |name: &str| match target
        .ask(&MachinesRequest::Allow { name: name.to_owned(), access: MachineAccess::Full(WorkSwitches::BOTH) })
    {
        MachinesAnswer::Code { id, code, .. } => (id, code),
        other => panic!("no code: {other:?}"),
    };
    let ((revoked, taken_back), (_, good)) = (code_for("Framework"), code_for("Elsewhere"));
    let pair = |code| {
        caller.ask(&MachinesRequest::Pair {
            access: None,
            name: "Mac mini".to_owned(),
            address,
            alternates: vec![],
            code,
        })
    };

    assert_eq!(target.ask(&MachinesRequest::Revoke { machine: None, code: revoked }), MachinesAnswer::Done);
    let with_revoked = pair(taken_back);
    let with_good = pair(good);

    assert!(matches!(with_revoked, MachinesAnswer::Refused { .. }), "{with_revoked:?}");
    assert_eq!(with_good, MachinesAnswer::Done);
    assert_eq!(target.members(), [member("Elsewhere", &[])]);
}

/// `peers` are each a name, a user, and whether the device is tagged. Every device's address is loopback's, where the
/// daemons listen.
fn tailscale(path: &SocketPath, own: &str, user: Option<i64>, peers: &[(&str, i64, bool)]) -> PathBuf {
    let folder = path.folder().join("tailscale");
    std::fs::create_dir_all(&folder).unwrap();
    let device = |name: &str, user: Option<i64>, tagged: bool| {
        let tags = if tagged { serde_json::json!(["tag:server"]) } else { serde_json::Value::Null };
        let mut device = serde_json::json!({
            "ID": format!("device-{name}"), "DNSName": format!("{name}.example-tailnet.ts.net."), "HostName": name,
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
    lithium_testing::program(&folder, "tailscale", script);
    folder
}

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

/// Makes a code no machine is given.
fn listening(daemon: &Daemon) -> SocketAddr {
    code_for(daemon, "nobody").1
}

fn approve(target: &Daemon, pending: MachinesAnswer, name: &str, access: MachineAccess) {
    let MachinesAnswer::PairingPending { id } = pending else { panic!("no request") };
    until("the matching request arrived", || target.requests().iter().any(|r| r.id == id && r.name == name));
    assert_eq!(target.ask(&MachinesRequest::Approve { id, access }), MachinesAnswer::Done);
}

#[tokio::test]
async fn tailscale_requires_the_same_user_and_approval_for_the_requesting_machine() {
    let (target_path, caller_path) = (SocketPath::new(), SocketPath::new());
    let target_tailscale = tailscale(&target_path, "framework", Some(1), &[("mac-mini", 1, false)]);
    let caller_tailscale = tailscale(&caller_path, "mac-mini", Some(1), &[("framework", 1, false)]);
    let target = Daemon::start_asking(&target_path, "127.0.0.1:0", Some(&target_tailscale));
    let caller = Daemon::start_asking(&caller_path, "0.0.0.0:0", Some(&caller_tailscale));
    let target_at = listening(&target);
    let caller_at = SocketAddr::from(([127, 0, 0, 1], listening(&caller).port()));
    let pair = MachinesRequest::PairTailnet {
        access: None,
        device: "framework".to_owned(),
        name: None,
        port: Some(target_at.port()),
    };

    // Another user's device, and a device and a machine of no user Tailscale names, which are not one user's.
    for (own, user) in [(Some(1), Some(2)), (None, None)] {
        tailscale(&target_path, "framework", own, &[("mac-mini", 1, false)]);
        whois(&target_tailscale, "mac-mini", user);
        let refused = caller.ask(&pair);

        assert!(matches!(refused, MachinesAnswer::Refused { .. }), "{own:?} took {user:?}: {refused:?}");
        assert_eq!((caller.members(), target.members()), (Vec::new(), Vec::new()), "{own:?} took {user:?}");
    }

    tailscale(&target_path, "framework", Some(1), &[("mac-mini", 1, false)]);
    whois(&target_tailscale, "mac-mini", Some(1));
    let mut join = caller.answers(&pair);
    let pending = join();
    assert!(target.members().is_empty() && caller.members().is_empty());
    approve(&target, pending, "mac-mini", MachineAccess::Full(WorkSwitches::BOTH));
    assert_eq!(join(), MachinesAnswer::Paired { name: "framework".to_owned(), address: target_at });

    assert_eq!(caller.members(), [member("framework", &[target_at])]);
    // A listener at every address publishes the caller's own addresses after the one the target found it at.
    let MachinesAnswer::Reachability { listening: published, .. } = caller.ask(&MachinesRequest::Reachability) else {
        panic!("no reachability")
    };
    let heard: Vec<_> = std::iter::once(caller_at).chain(published.into_iter().filter(|at| *at != caller_at)).collect();
    until("learned where the caller listens", || target.members() == [member("mac-mini", &heard)]);
    for (from, to) in [(&caller_path, "framework"), (&target_path, "mac-mini")] {
        let (_, linked) = Client::link(&from.0, to).await;
        assert_eq!(linked, MachinesAnswer::Done, "no link to {to}");
    }
}

#[test]
fn headless_approval_defaults_to_limited_access_and_only_the_original_caller_can_redeem_it() {
    let (desk, first, second) = (SocketPath::new(), SocketPath::new(), SocketPath::new());
    let devices = tailscale(&desk, "desk", Some(1), &[("laptop", 1, false)]);
    let target = Daemon::start_asking(&desk, "127.0.0.1:0", Some(&devices));
    whois(&devices, "laptop", Some(1));
    let peers = tailscale(&first, "laptop", Some(1), &[("desk", 1, false)]);
    let caller = Daemon::start_asking(&first, "127.0.0.1:0", Some(&peers));
    let other = Daemon::start_asking(&second, "127.0.0.1:0", Some(&peers));
    let pair = MachinesRequest::PairTailnet {
        access: None,
        device: "desk".into(),
        name: None,
        port: Some(listening(&target).port()),
    };
    let mut join = caller.answers(&pair);
    let MachinesAnswer::PairingPending { id } = join() else { panic!("no request") };
    let mut second_join = other.answers(&pair);
    let MachinesAnswer::PairingPending { id: other_id } = second_join() else { panic!("no second request") };
    assert_ne!(id, other_id);
    until("both devices have pending requests", || target.requests().len() == 2);
    let mut command = Command::new(env!("CARGO_BIN_EXE_lithiumd"));
    desk.set_daemon_paths(&mut command);
    let approved = command
        .env("HOME", desk.home())
        .env("PATH", desk.without_providers())
        .args(["pair", "--approve", &id.to_string()])
        .output()
        .unwrap();
    assert!(approved.status.success(), "{}", String::from_utf8_lossy(&approved.stderr));
    assert!(matches!(join(), MachinesAnswer::Paired { .. }));
    assert!(other.members().is_empty());
    assert_eq!(target.member("laptop").access, MachineAccess::Limited);
}

#[test]
fn only_full_access_can_review_and_approve_a_join_through_another_member() {
    let [hub, entry, viewer, worker, joining] = std::array::from_fn(|_| SocketPath::new());
    let devices = tailscale(&entry, "entry", Some(1), &[("laptop", 1, false)]);
    whois(&devices, "laptop", Some(1));
    let peers = tailscale(&joining, "laptop", Some(1), &[("entry", 1, false)]);
    let hub = Daemon::start(&hub, "127.0.0.1:0");
    let entry = Daemon::start_asking(&entry, "127.0.0.1:0", Some(&devices));
    let viewer = Daemon::start(&viewer, "");
    let worker = Daemon::start(&worker, "");
    let laptop = Daemon::start_asking(&joining, "", Some(&peers));
    let add = |machine: &Daemon, name, access| {
        let (code, address) = invite(&hub, name, access);
        let pair =
            MachinesRequest::Pair { access: Some(access), name: "hub".into(), address, alternates: vec![], code };
        assert_eq!(machine.ask(&pair), MachinesAnswer::Done);
    };
    add(&entry, "entry", MachineAccess::Full(WorkSwitches::BOTH));
    add(&viewer, "viewer", MachineAccess::Full(WorkSwitches::NEITHER));
    let access = MachineAccess::Full(WorkSwitches::NEITHER);
    let mut join = laptop.answers(&MachinesRequest::PairTailnet {
        access: Some(access),
        device: "entry".into(),
        name: None,
        port: Some(listening(&entry).port()),
    });
    let MachinesAnswer::PairingPending { id } = join() else { panic!("no request") };
    until("the controller saw the same request", || {
        viewer.requests().iter().any(|r| r.id == id && r.name == "laptop" && r.requested == Some(access))
    });
    // The group can gain a member while the request waits.
    add(&worker, "worker", MachineAccess::Limited);
    until("the entry learned of the worker", || entry.members().iter().any(|m| m.name == "worker"));
    assert!(worker.requests().is_empty());
    // The approver grants the access asked for, and may change the work switches that came with it.
    let granted = MachineAccess::Full(WorkSwitches { run_threads: true, take_work: false });
    let allow = MachinesRequest::Approve { id, access: granted };
    assert!(matches!(worker.ask(&allow), MachinesAnswer::Refused { .. }));
    assert!(matches!(
        viewer.ask(&MachinesRequest::Approve { id, access: MachineAccess::Limited }),
        MachinesAnswer::Refused { .. }
    ));
    assert!(laptop.members().is_empty());
    assert_eq!(viewer.ask(&allow), MachinesAnswer::Done);
    let joined = join();
    assert!(matches!(joined, MachinesAnswer::Paired { .. }), "{joined:?}");
    assert_eq!(hub.member("laptop").access, granted);
    assert!(matches!(hub.ask(&allow), MachinesAnswer::Refused { .. }));
    until("the request disappeared", || viewer.requests().is_empty());
}

#[test]
fn a_tagged_or_shared_machine_cannot_list_a_users_other_devices_as_its_own() {
    let path = SocketPath::new();
    let tailnet = tailscale(&path, "desk", Some(1), &[("laptop", 1, false)]);
    let daemon = Daemon::start_asking(&path, "", Some(&tailnet));
    let devices = || match daemon.ask(&MachinesRequest::Tailnet) {
        MachinesAnswer::Tailnet { devices } => devices,
        _ => panic!("Tailscale status unavailable"),
    };
    assert_eq!(devices()[0].name, "laptop");
    let file = tailnet.join("status.json");
    let status: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    for (field, value) in [("Tags", serde_json::json!(["tag:server"])), ("ShareeNode", true.into())] {
        let mut restricted = status.clone();
        restricted["Self"][field] = value;
        std::fs::write(&file, restricted.to_string()).unwrap();
        assert!(devices().is_empty(), "{field} retained the user's devices");
    }
}

/// Offering a renamed device for pairing again would silently misreport membership.
#[test]
fn an_offline_machine_that_runs_no_work_is_still_recognized_after_a_restart_and_tailnet_rename() {
    let (desk, laptop) = (SocketPath::new(), SocketPath::new());
    let devices = tailscale(&desk, "desk", Some(1), &[("laptop", 1, false)]);
    let peers = tailscale(&laptop, "laptop", Some(1), &[("desk", 1, false)]);
    whois(&devices, "laptop", Some(1));
    let target = Daemon::start_asking(&desk, "127.0.0.1:0", Some(&devices));
    let caller = Daemon::start_asking(&laptop, "", Some(&peers));
    let pair = MachinesRequest::PairTailnet {
        access: Some(MachineAccess::Full(WorkSwitches::NEITHER)),
        device: "desk".to_owned(),
        name: None,
        port: Some(listening(&target).port()),
    };
    let mut join = caller.answers(&pair);
    approve(&target, join(), "laptop", MachineAccess::Full(WorkSwitches::NEITHER));
    assert!(matches!(join(), MachinesAnswer::Paired { .. }));
    until("controller in group", || target.member("laptop").access == MachineAccess::Full(WorkSwitches::NEITHER));
    caller.stop();
    target.stop();

    let path = devices.join("status.json");
    let mut status: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let device = &mut status["Peer"]["nodekey:laptop"];
    device["DNSName"] = "renamed.example-tailnet.ts.net.".into();
    device["TailscaleIPs"] = serde_json::json!(["100.64.1.2"]);
    device["Online"] = false.into();
    std::fs::write(&path, status.to_string()).unwrap();
    let again = Daemon::start_asking(&desk, "127.0.0.1:0", Some(&devices));
    let MachinesAnswer::Tailnet { devices } = again.ask(&MachinesRequest::Tailnet) else { panic!("no tailnet") };
    assert_eq!(devices.iter().find(|d| d.name == "renamed").and_then(|d| d.member.as_deref()), Some("laptop"));
}

#[test]
fn a_fresh_service_never_grants_tailscale_pairing_for_local_network_consent() {
    let path = SocketPath::new();
    let tailnet = tailscale(&path, "laptop", Some(1), &[("desktop", 1, false)]);
    let start = || Daemon::start_asking(&path, "tailscale-after-kind", Some(&tailnet));
    let daemon = start();
    let local = |answer: MachinesAnswer| {
        assert!(
            matches!(&answer, MachinesAnswer::Reachability { by: None, listening, .. } if listening.is_empty()),
            "{answer:?}"
        );
    };
    let fresh = daemon.ask(&MachinesRequest::Reachability);
    assert!(matches!(fresh, MachinesAnswer::Reachability { needs_access: true, .. }));
    local(fresh);
    let enabled = daemon.ask(&MachinesRequest::SetLan { enabled: true });
    assert!(matches!(enabled, MachinesAnswer::Reachability { by: Some(ReachableBy::Code), .. }));
    local(daemon.ask(&MachinesRequest::SetLan { enabled: false }));
    daemon.stop();
    local(start().ask(&MachinesRequest::Reachability));
}

#[tokio::test]
async fn a_machine_with_both_work_switches_off_keeps_its_pairing_policy_and_link_but_refuses_work_even_after_restart() {
    let (target_path, caller_path) = (SocketPath::new(), SocketPath::new());
    let target_tailscale = tailscale(&target_path, "framework", Some(1), &[("mac-mini", 1, false)]);
    let caller_tailscale = tailscale(&caller_path, "mac-mini", Some(1), &[("framework", 1, false)]);
    whois(&target_tailscale, "mac-mini", Some(1));
    let address = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let listen = address.to_string();
    let target = Daemon::start_asking(&target_path, &listen, Some(&target_tailscale));
    let caller = Daemon::start_asking(&caller_path, "", Some(&caller_tailscale));
    let made = |target: &Daemon, access| target.ask(&MachinesRequest::SetAccess { machine: None, access });
    let (controller, both) = (MachineAccess::Full(WorkSwitches::NEITHER), MachineAccess::Full(WorkSwitches::BOTH));
    let stands = |access, listening| MachinesAnswer::Reachability {
        needs_access: false,
        access,
        by: Some(ReachableBy::Code),
        lan: None,
        listening,
    };

    let code_only = target.ask(&MachinesRequest::SetReachability { by: ReachableBy::Code });
    assert_eq!(code_only, stands(both, vec![address]));
    let pair = MachinesRequest::PairTailnet {
        access: None,
        device: "framework".to_owned(),
        name: None,
        port: Some(address.port()),
    };
    assert!(matches!(caller.ask(&pair), MachinesAnswer::Refused { .. }));
    let nothing = MachinesAnswer::Machines {
        members: Vec::new(),
        dialed_at: Vec::new(),
        codes: Vec::new(),
        pairing_requests: Vec::new(),
        trust: Default::default(),
    };
    assert_eq!((caller.ask(&MachinesRequest::List), target.ask(&MachinesRequest::List)), (nothing.clone(), nothing));
    let (code, _) = code_for(&target, "Framework");
    let pair = MachinesRequest::Pair { access: None, name: "Mac mini".to_owned(), address, alternates: vec![], code };
    assert_eq!(caller.ask(&pair), MachinesAnswer::Done);
    let mut linked = Client::join_on(&caller_path.0, "Mac mini").await;

    assert_eq!(made(&target, controller), MachinesAnswer::Access { machine: None, access: controller });
    let start = || request::Start {
        agent: Some("test".into()),
        selection: None,
        folder: temp_folder(),
        worktree: None,
        first: None,
        send_id: lithium_protocol::SendId::new().unwrap(),
    };
    assert!(linked.opened(start()).await.is_err());
    assert!(Client::join(&target_path.0).await.opened(start()).await.is_err());

    target.stop();
    let target = Daemon::start_asking(&target_path, &listen, Some(&target_tailscale));
    // The local socket can answer before the network listener has bound its address.
    until("the restarted controller resumed listening with code pairing", || {
        target.ask(&MachinesRequest::Reachability) == stands(controller, vec![address])
    });
    let mut linked = Client::join_on(&caller_path.0, "Mac mini").await;
    assert!(linked.opened(start()).await.is_err());
    // The hub must keep full access until it transfers the group.
    assert!(matches!(made(&target, MachineAccess::Limited), MachinesAnswer::Refused { .. }));
    assert!(linked.opened(start()).await.is_err());
    let machine = Some("Mac mini".to_owned());
    let made = caller.ask(&MachinesRequest::SetAccess { machine: machine.clone(), access: both });
    assert_eq!(made, MachinesAnswer::Access { machine, access: both });
    assert_eq!(target.ask(&MachinesRequest::Reachability), stands(both, vec![address]));
    linked.opened(start()).await.unwrap();
}

#[test]
fn a_lan_listener_tells_the_group_real_addresses_at_its_port() {
    let path = SocketPath::new();
    let daemon = Daemon::start(&path, "lan:0");
    // The local socket can answer before the network listener has bound its address.
    until("the lan listener published real addresses", || {
        matches!(daemon.ask(&MachinesRequest::Reachability), MachinesAnswer::Reachability { listening, .. }
            if !listening.is_empty() && listening.iter().all(|at| !at.ip().is_unspecified() && at.port() != 0))
    });
}

#[tokio::test]
async fn a_machine_with_both_work_switches_off_preserves_queued_messages_until_it_can_run_work_again() {
    let path = SocketPath::new();
    let daemon = Daemon::start(&path, "127.0.0.1:0");
    daemon.ask(&MachinesRequest::Reachability);
    let (mut client, mut thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
    client.say(thread.id, "first").await;
    client.follow_until(&mut thread, |t| t.running_turn.is_some()).await;
    client.say(thread.id, "second").await;
    client.follow_until(&mut thread, |t| !t.waiting.is_empty()).await;
    let role = |access| MachinesRequest::SetAccess { machine: None, access };
    daemon.ask(&role(MachineAccess::Full(WorkSwitches::NEITHER)));
    client.follow_until(&mut thread, |t| t.running_turn.is_none()).await;
    daemon.stop();
    let again = Daemon::start(&path, "127.0.0.1:0");
    again.ask(&MachinesRequest::Reachability);
    let mut client = Client::join(&path.0).await;
    let mut resumed = client.open(thread.id).await;
    assert_eq!(resumed.waiting, thread.waiting);
    again.ask(&role(MachineAccess::Full(WorkSwitches::BOTH)));
    client.settle(&mut resumed).await;
    assert_eq!(
        resumed.items.iter().filter(|item| item.kind == ItemKind::UserMessage && item.text == "second").count(),
        1
    );
}

/// A machine with limited access that still listed a folder as a project would show its copy of the name and settings
/// beside the project's own, and take changes that nothing shows. What the folder held must be there when the machine
/// has full access again, since the user typed it and nothing else keeps it.
#[tokio::test]
async fn limited_access_makes_folders_checkouts_that_take_no_settings_and_projects_again_with_what_they_held() {
    let path = SocketPath::new();
    let daemon = Daemon::start(&path, "127.0.0.1:0");
    let made = |access| daemon.ask(&MachinesRequest::SetAccess { machine: None, access });
    // Answered once the daemon listens at its socket.
    daemon.ask(&MachinesRequest::Reachability);
    let mut client = Client::join(&path.0).await;
    let folder = temp_folder();
    let project = client.call(request::AddProject { folder: folder.clone() }).await.unwrap();
    let setup = ProjectAction {
        id: "setup".to_owned(),
        name: "Setup".to_owned(),
        command: "true".to_owned(),
        run_on_worktree_create: true,
        agent_waits: false,
    };
    let defaults = Defaults { model: None, mode: Some(RuntimeMode::ApprovalRequired) };
    let edit = |change| EditProject { machine: None, project, change };
    client.call(edit(ProjectChange::Rename("Atlas".to_owned()))).await.unwrap();
    client.call(edit(ProjectChange::Defaults(defaults.clone()))).await.unwrap();
    client.call(edit(ProjectChange::Actions(vec![setup.clone()]))).await.unwrap();
    let held = Client::project(&path.0, project).await;

    assert_eq!(made(MachineAccess::Limited), MachinesAnswer::Access { machine: None, access: MachineAccess::Limited });
    let as_worker = Client::project(&path.0, project).await;
    let refused = [
        client.call(edit(ProjectChange::Rename("Other".to_owned()))).await,
        client.call(edit(ProjectChange::Defaults(Defaults::default()))).await,
        client.call(edit(ProjectChange::Actions(Vec::new()))).await,
    ];
    assert_eq!(
        made(MachineAccess::Full(WorkSwitches::BOTH)),
        MachinesAnswer::Access { machine: None, access: MachineAccess::Full(WorkSwitches::BOTH) }
    );
    let again = Client::project(&path.0, project).await;

    let name = folder.rsplit(['/', std::path::MAIN_SEPARATOR]).next().unwrap().to_owned();
    let bare =
        Project { title: name, defaults: Defaults::default(), actions: Vec::new(), checkout: true, ..held.clone() };
    assert_eq!(as_worker, bare);
    assert!(refused.iter().all(Result::is_err));
    assert_eq!((held.title.as_str(), &held.defaults, &held.actions), ("Atlas", &defaults, &vec![setup]));
    assert_eq!(again, held);
}

/// A reconnecting owner reports its local folders again, including their original settings. Treating
/// that as an edit would silently revert both a collaborator's changes and the selected checkout.
#[tokio::test]
async fn matching_checkouts_keep_their_paths_and_share_the_latest_settings_across_reconnects() {
    let checkout = |path: &SocketPath| {
        let folder = crate::repository::repository(path, "atlas");
        crate::repository::git(&folder, &["remote", "add", "origin", "https://example.com/org/atlas.git"]);
        crate::repository::text(&folder).to_owned()
    };
    let (left, taking) = (SocketPath::new(), SocketPath::new());
    let (from, to) = (Daemon::start(&left, "127.0.0.1:0"), Daemon::start(&taking, "127.0.0.1:0"));
    // Answered once each daemon listens at its socket.
    for daemon in [&from, &to] {
        daemon.ask(&MachinesRequest::Reachability);
    }
    let (mut home, mut other) = (Client::join(&left.0).await, Client::join(&taking.0).await);
    let (folder, away) = (checkout(&left), checkout(&taking));
    let project = home.call(request::AddProject { folder: folder.clone() }).await.unwrap();
    let setup = ProjectAction {
        id: "setup".to_owned(),
        name: "Setup".to_owned(),
        command: "true".to_owned(),
        run_on_worktree_create: true,
        agent_waits: false,
    };
    let defaults = Defaults { model: None, mode: Some(RuntimeMode::ApprovalRequired) };
    let edit = |change| EditProject { machine: None, project, change };
    home.call(edit(ProjectChange::Defaults(defaults.clone()))).await.unwrap();
    home.call(edit(ProjectChange::Actions(vec![setup.clone()]))).await.unwrap();
    let (code, address) = code_for(&from, "Laptop");
    assert_eq!(
        to.ask(&MachinesRequest::Pair { access: None, name: "Desk".to_owned(), address, alternates: vec![], code }),
        MachinesAnswer::Done
    );
    tokio::time::timeout(crate::client::HUNG, async {
        while home.call(edit(ProjectChange::Rename("Atlas".to_owned()))).await.is_err() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    let switch = |on| {
        let change = MachinesRequest::Switch { name: "Desk".to_owned(), on };
        assert!(matches!(to.ask(&change), MachinesAnswer::Switched { .. }));
    };
    switch(false);
    let there = other.call(request::AddProject { folder: away.clone() }).await.unwrap();
    let local = EditProject { machine: None, project: there, change: ProjectChange::Rename("Local copy".to_owned()) };
    other.call(local).await.unwrap();
    assert_eq!(Client::project(&taking.0, there).await.title, "Local copy");
    switch(true);
    let matched = tokio::time::timeout(crate::client::HUNG, async {
        loop {
            let shared = Client::project(&taking.0, there).await;
            if shared.checkout {
                break shared;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        (&matched.folder, matched.title.as_str(), matched.defaults, matched.actions),
        (&away, "Atlas", defaults, vec![setup])
    );
    other.call(EditProject { machine: None, project: there, change: ProjectChange::Prefer }).await.unwrap();
    drop(other);
    to.stop();

    home.call(edit(ProjectChange::Rename("Atlas revised".to_owned()))).await.unwrap();
    let original = Client::project(&left.0, project).await;
    assert_eq!((&original.folder, original.checkout), (&folder, true));
    let again = Daemon::start(&taking, "127.0.0.1:0");
    again.ask(&MachinesRequest::Reachability);
    let current = tokio::time::timeout(crate::client::HUNG, async {
        loop {
            let shared = Client::project(&taking.0, there).await;
            if shared.title == "Atlas revised" {
                break shared;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!((current.folder, current.checkout), (away, false));
}

/// What 0.19.2 and earlier wrote for a machine reachable by nobody: such a machine must never listen, even for the
/// moment before its kind is read.
#[test]
fn a_home_kept_as_reachable_by_nobody_stays_closed_when_pairing_with_both_work_switches_off() {
    let path = SocketPath::new();
    let address = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let machines = path.state().join("machines");
    std::fs::create_dir_all(&machines).unwrap();
    let kept = r#"{"format":"lithium-reachable","version":1,"by":"nobody"}"#;
    std::fs::write(machines.join("reachable.json"), kept).unwrap();

    let daemon = Daemon::start(&path, &address.to_string());
    let stands = daemon.ask(&MachinesRequest::Reachability);
    assert!(TcpStream::connect(address).is_err());
    let host_path = SocketPath::new();
    let host = Daemon::start(&host_path, "127.0.0.1:0");
    let confirm = reviewed_with_both_work_switches_off(&daemon, &host, PairingGoal::FormThere);
    let answer = daemon.ask(&confirm);
    assert!(matches!(answer, MachinesAnswer::Paired { .. }), "{answer:?}");
    assert!(TcpStream::connect(address).is_err());
    let log = daemon.stop();

    let controller = MachineAccess::Full(WorkSwitches::NEITHER);
    assert!(
        matches!(&stands, MachinesAnswer::Reachability { access, listening, .. } if *access == controller && listening.is_empty()),
        "{stands:?}"
    );
    assert!(!log.contains("listening for other machines at"), "{log}");
    assert_eq!(std::fs::read_to_string(machines.join("reachable.json")).unwrap(), kept);
}

#[test]
fn a_failed_join_through_a_member_keeps_what_the_new_machine_had_and_how_it_is_reached() {
    let (hub_path, member_path, laptop_path) = (SocketPath::new(), SocketPath::new(), SocketPath::new());
    let hub = Daemon::start(&hub_path, "127.0.0.1:0");
    let member = Daemon::start(&member_path, "127.0.0.1:0");
    let laptop = Daemon::start(&laptop_path, "");
    let (code, address) = code_for(&hub, "Desk");
    let pair = MachinesRequest::Pair { access: None, name: "Hub".into(), address, alternates: vec![], code };
    assert_eq!(member.ask(&pair), MachinesAnswer::Done);

    let before = laptop.ask(&MachinesRequest::Reachability);
    let confirm = reviewed_with_both_work_switches_off(&laptop, &member, PairingGoal::Join);
    hub.stop();
    let answer = laptop.ask(&confirm);
    assert!(matches!(answer, MachinesAnswer::Refused { .. }), "{answer:?}");
    assert_eq!(laptop.ask(&MachinesRequest::Reachability), before);
    laptop.stop();
    assert_eq!(Daemon::start(&laptop_path, "").ask(&MachinesRequest::Reachability), before);
}

#[tokio::test]
async fn a_machine_added_on_one_member_is_listed_by_every_member_and_each_links_to_each() {
    let paths = [SocketPath::new(), SocketPath::new(), SocketPath::new()];
    let [a, b, c] = paths.each_ref().map(|path| Daemon::start(path, "127.0.0.1:0"));
    let (code, a_at) = code_for(&a, "B");
    assert_eq!(
        b.ask(&MachinesRequest::Pair { access: None, name: "A".to_owned(), address: a_at, alternates: vec![], code }),
        MachinesAnswer::Done
    );
    // A member cannot publish an invitation while cut off from the hub.
    let switch = |daemon: &Daemon, name: &str, on| {
        let answer = daemon.ask(&MachinesRequest::Switch { name: name.to_owned(), on });
        assert!(matches!(answer, MachinesAnswer::Switched { .. }));
    };
    switch(&a, "B", false);
    switch(&b, "A", false);
    let (code, b_at) = code_for(&b, "C");
    let join = |code| {
        c.ask(&MachinesRequest::Pair { access: None, name: "B".to_owned(), address: b_at, alternates: vec![], code })
    };
    assert!(matches!(join(code), MachinesAnswer::Refused { .. }));
    assert!(c.members().is_empty());
    switch(&b, "A", true);
    switch(&a, "B", true);
    assert_eq!(join(code_for(&b, "C").0), MachinesAnswer::Done);
    let c_at = listening(&c);

    for (daemon, others) in
        [(&a, [("B", b_at), ("C", c_at)]), (&b, [("A", a_at), ("C", c_at)]), (&c, [("B", b_at), ("A", a_at)])]
    {
        let mut wanted = others.map(|(name, at)| member(name, &[at])).to_vec();
        wanted.sort_by(|one, other| one.name.cmp(&other.name));
        let sorted = || {
            let mut members = daemon.members();
            members.sort_by(|one, other| one.name.cmp(&other.name));
            members
        };
        until("listed every other member where it listens", || sorted() == wanted);
    }
    for (from, others) in [(&paths[0], ["B", "C"]), (&paths[1], ["A", "C"]), (&paths[2], ["A", "B"])] {
        for to in others {
            let (_, linked) = Client::link(&from.0, to).await;
            assert_eq!(linked, MachinesAnswer::Done, "no link to {to}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hub_outage_preserves_work_between_peers_but_a_restart_requires_a_new_introduction() {
    let [home, left, right] = [SocketPath::new(), SocketPath::new(), SocketPath::new()];
    let [hub, parent, child] = [&home, &left, &right].map(|path| Daemon::start(path, "127.0.0.1:0"));
    for (name, daemon) in [("Parent", &parent), ("Child", &child)] {
        let (code, address) = code_for(&hub, name);
        let join = MachinesRequest::Pair { access: None, name: "Hub".into(), address, alternates: vec![], code };
        assert_eq!(daemon.ask(&join), MachinesAnswer::Done);
    }
    until("the members know each other", || {
        parent.listed().iter().any(|m| m.name == "Child" && !m.addresses.is_empty())
            && child.listed().iter().any(|m| m.name == "Parent" && !m.addresses.is_empty())
    });
    let hub_at = listening(&hub);
    let child_at = listening(&child);
    drop(Client::join_on(&left.0, "Child").await);
    hub.stop();
    until("the parent loses the hub", || !parent.member("Hub").connected);
    drop(Client::join_on(&right.0, "Parent").await);
    drop(Client::join_on(&left.0, "Child").await);
    child.stop();
    until("the work connection ends", || !parent.member("Child").connected);
    let child = Daemon::start(&right, &child_at.to_string());
    until("the child is listening again", || listening(&child) == child_at);
    let (_, answer) = Client::link(&left.0, "Child").await;
    assert!(matches!(answer, MachinesAnswer::Unreachable { .. }), "{answer:?}");
    let hub = Daemon::start(&home, &hub_at.to_string());
    until("both members are back with the hub", || hub.listed().iter().filter(|m| m.connected).count() == 2);
    drop(Client::join_on(&left.0, "Child").await);
}

/// Windows keeps no private project files yet.
#[cfg(unix)]
#[tokio::test]
async fn sharing_a_private_file_reaches_only_selected_checkouts_and_preserves_a_different_local_copy() {
    use lithium_protocol::environment::{EnvironmentAction, SharedFiles};

    let (group, source, target) = (SocketPath::new(), SocketPath::new(), SocketPath::new());
    let listen = "127.0.0.1:0";
    let (hub, first, second) =
        (Daemon::start(&group, listen), Daemon::start(&source, listen), Daemon::start(&target, listen));
    for (name, joining) in [("Desk", &first), ("Laptop", &second)] {
        let (code, address) = code_for(&hub, name);
        assert_eq!(
            joining.ask(&MachinesRequest::Pair { access: None, name: "Hub".into(), address, alternates: vec![], code }),
            MachinesAnswer::Done
        );
    }

    let checkout = async |path: &SocketPath| {
        let root = crate::repository::repository(path, "atlas");
        crate::repository::git(&root, &["remote", "add", "origin", "https://example.test/org/atlas.git"]);
        std::fs::write(root.join(".gitignore"), "shared.private\nconflict.private\n").unwrap();
        let folder = crate::repository::text(&root).to_owned();
        let project = Client::join(&path.0).await.call(request::AddProject { folder }).await.unwrap();
        (root, project)
    };
    let (excluded, other) = checkout(&group).await;
    let (left, project) = checkout(&source).await;
    let (right, there) = checkout(&target).await;
    std::fs::write(left.join("shared.private"), "shared example data").unwrap();
    std::fs::write(left.join("conflict.private"), "desk copy").unwrap();
    std::fs::write(right.join("conflict.private"), "laptop copy").unwrap();

    let environment = |daemon: &Daemon<'_>, project, action| {
        let request = MachinesRequest::Environment { machine: None, project, action: Box::new(action) };
        match daemon.ask(&request) {
            MachinesAnswer::Environment { status } => *status,
            MachinesAnswer::Refused { reason } => panic!("the daemon refused the project environment. {reason}"),
            _ => panic!("unexpected response to the project environment request"),
        }
    };
    let inspect = |daemon: &Daemon<'_>, project| environment(daemon, project, EnvironmentAction::Inspect);
    until("all three checkouts registered", || inspect(&first, project).checkouts.len() == 3);
    let here = inspect(&first, project);
    let mut choices = here.choices.clone();
    choices.shared = SharedFiles {
        participants: [here.here, inspect(&second, there).here].into(),
        files: ["shared.private".to_owned(), "conflict.private".to_owned()].into(),
    };
    environment(&first, project, EnvironmentAction::Save { expected: here.choices, choices });

    until("the selected checkout received the shared file", || right.join("shared.private").is_file());
    // Reconcile the existing copies too, including the checkout that was left out.
    inspect(&first, project);
    inspect(&second, there);
    inspect(&hub, other);
    assert!(std::fs::read(right.join("shared.private")).unwrap() == b"shared example data");
    assert!(!excluded.join("shared.private").exists());
    assert!(!excluded.join("conflict.private").exists());
    assert!(std::fs::read(left.join("conflict.private")).unwrap() == b"desk copy");
    assert!(std::fs::read(right.join("conflict.private")).unwrap() == b"laptop copy");
}

#[cfg(unix)]
#[tokio::test]
async fn shared_provider_defaults_keep_existing_native_choices_until_reset() {
    use lithium_protocol::{AccountChange, PreferenceEdit, ProviderSetting};
    let (first, second) = (SocketPath::new(), SocketPath::new());
    let native = second.home().join(".claude/settings.json");
    std::fs::create_dir_all(native.parent().unwrap()).unwrap();
    std::fs::write(&native, r#"{"model":"sonnet","attribution":{"commit":"personal"}}"#).unwrap();
    let (_hub, _member) = paired(&first, &second);
    let mut hub = Client::join(&first.0).await;
    let mut member = Client::join(&second.0).await;
    for client in [&mut hub, &mut member] {
        for change in [
            AccountChange::SetProviderEnabled { provider: "claude".into(), enabled: true },
            AccountChange::AddProfile { provider: "claude".into(), name: "Work".into() },
        ] {
            client.call(request::ChangeAccount { change }).await.unwrap();
        }
    }
    let edit = |before, edit| request::ChangeAccount {
        change: AccountChange::SetPreference { account: "claude".into(), before, edit },
    };
    let hub_settings = hub.workspace().await.accounts.into_iter().find(|a| a.id == "claude").unwrap();
    for (key, value) in [(ProviderSetting::Attribution, "off"), (ProviderSetting::Model, "opus")] {
        let before = hub_settings.preferences.iter().find(|p| p.key == key).unwrap();
        hub.call(edit(before.clone(), PreferenceEdit::Set(Some(value.into())))).await.unwrap();
    }
    let model = |path: &Path| {
        let bytes = std::fs::read(path).unwrap();
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["model"].clone()
    };
    let work = second.home().join(".claude-work/settings.json");
    // The files are written before the change is listed, and an edit made from an earlier listing is refused.
    let before = crate::client::until("listed the group's model", async || {
        let primary = member.workspace().await.accounts.into_iter().find(|a| a.id == "claude")?;
        primary
            .preferences
            .into_iter()
            .find(|p| p.key == ProviderSetting::Model && p.default.as_deref() == Some("opus"))
    })
    .await;
    assert_eq!((model(&work), model(&native)), ("opus".into(), "sonnet".into()));
    member.call(edit(before, PreferenceEdit::Inherit)).await.unwrap();
    assert_eq!(model(&native), "opus");
    let attribution = |path: &Path| {
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(path).unwrap()).unwrap()["attribution"]["commit"]
            .clone()
    };
    assert_eq!(attribution(&native), "personal");
    assert_eq!(attribution(&work), "");
}
#[cfg(unix)]
#[tokio::test]
async fn editing_the_group_does_not_replace_newer_cli_settings() {
    use lithium_protocol::{AccountChange, PreferenceEdit, ProviderSetting};
    let (first, second) = (SocketPath::new(), SocketPath::new());
    let (_hub, _member) = paired(&first, &second);
    let mut hub = Client::join(&first.0).await;
    for change in [
        AccountChange::SetProviderEnabled { provider: "claude".into(), enabled: true },
        AccountChange::AddProfile { provider: "claude".into(), name: "Work".into() },
    ] {
        hub.call(request::ChangeAccount { change }).await.unwrap();
    }
    let primary = hub.workspace().await.accounts.into_iter().find(|a| a.id == "claude").unwrap();
    let before = primary.preferences.into_iter().find(|p| p.key == ProviderSetting::Model).unwrap();
    let native = first.home().join(".claude/settings.json");
    std::fs::create_dir_all(native.parent().unwrap()).unwrap();
    std::fs::write(&native, r#"{"model":"haiku"}"#).unwrap();
    let request = request::ChangeAccount {
        change: AccountChange::SetPreference {
            account: "claude".into(),
            before,
            edit: PreferenceEdit::Set(Some("opus".into())),
        },
    };
    assert!(hub.call(request).await.is_err());
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&std::fs::read(native).unwrap()).unwrap()["model"], "haiku");
}

#[cfg(unix)]
#[tokio::test]
async fn a_remote_sign_in_changes_only_the_selected_account() {
    use lithium_protocol::{AccountChange, Bytes, Ended, SignIn, Streamed};

    let (target, caller) = (SocketPath::new(), SocketPath::new());
    target.without_providers();
    lithium_testing::program(
        &target.folder().join("providers"),
        "claude",
        r#"#!/bin/sh
case "$CLAUDE_CONFIG_DIR" in
    "$HOME"/*) account=$CLAUDE_CONFIG_DIR ;;
    *) account=$HOME ;;
esac
case "$*" in
    "auth login")
        echo 'Continue in your browser'
        read -r answer && [ "$answer" = ok ] || exit 1
        : > "$account/connected" ;;
    "auth status")
        if [ -f "$account/connected" ]; then
            echo '{"loggedIn":true,"email":"user@example.test"}'
        else
            echo '{"loggedIn":false}'
            exit 1
        fi ;;
    *) exit 1 ;;
esac
"#,
    );
    let (_target, _caller) = paired(&target, &caller);
    let mut client = Client::join_on(&caller.0, "Mac mini").await;
    for change in [
        AccountChange::SetProviderEnabled { provider: "claude".into(), enabled: true },
        AccountChange::AddProfile { provider: "claude".into(), name: "Work".into() },
    ] {
        client.call(request::ChangeAccount { change }).await.unwrap();
    }
    let work = client.workspace().await.accounts.into_iter().find(|account| account.isolated).unwrap();
    let stream = client.subscribe(request::ProviderLogin { agent: work.id }).await.unwrap();
    let Streamed::Item(screen) = client.streamed::<request::ProviderLogin>(stream).await else {
        panic!("the sign-in did not open");
    };
    client.call(request::ProviderLoginInput { session: screen.session, bytes: Bytes(b"ok\r".to_vec()) }).await.unwrap();
    let signed_in = loop {
        if let Streamed::End(end) = client.streamed::<request::ProviderLogin>(stream).await {
            let Ended::Completed(status) = end else { panic!("the sign-in did not complete") };
            break status.sign_in;
        }
    };
    let default = client.call(request::ProviderLoginStatus { agent: "claude".into() }).await.unwrap();
    assert_eq!((signed_in, default.sign_in), (SignIn::SignedIn, SignIn::SignedOut));
}

#[cfg(unix)]
fn with_claude(target: &SocketPath) {
    target.without_providers();
    lithium_testing::program(
        &target.folder().join("providers"),
        "claude",
        r#"#!/bin/sh
case "$*" in
    "auth login") : > "$HOME/signed-in"; exit 0 ;;
    "auth status") echo '{"loggedIn":true}'; exit 0 ;;
esac
login=old
if [ -f "$HOME/signed-in" ]; then login=new; fi
while read -r line; do
    case "$line" in
        *'"type":"control_request"'*)
            id=${line##*'"request_id":"'}
            printf '{"type":"control_response","response":{"request_id":"%s","subtype":"success","response":{"errors":{}}}}\n' "${id%%'"'*}" ;;
        *'"type":"user"'*)
            uuid=${line##*'"uuid":"'}
            uuid=${uuid%%'"'*}
            printf '{"type":"system","subtype":"init","session_id":"session","user_message_uuids":["%s"]}\n' "$uuid"
            printf '{"type":"assistant","message":{"id":"%s","content":[{"type":"text","text":"%s"}]}}\n' "$uuid" "$login"
            printf '{"type":"result","subtype":"success","is_error":false,"user_message_uuids":["%s"]}\n' "$uuid" ;;
    esac
done
"#,
    );
}

#[cfg(unix)]
#[tokio::test]
async fn threads_of_removed_accounts_and_connections_stay_readable_and_require_an_explicit_switch() {
    use lithium_protocol::{AccountChange, ProxyChange};

    let path = SocketPath::new();
    with_claude(&path);
    let daemon = Daemon::start(&path, "");
    daemon.listed();
    let mut client = Client::join(&path.0).await;
    for change in [
        AccountChange::SetProviderEnabled { provider: "claude".into(), enabled: true },
        AccountChange::AddProfile { provider: "claude".into(), name: "Work".into() },
    ] {
        client.call(request::ChangeAccount { change }).await.unwrap();
    }
    crate::proxies::connect(&mut client).await;
    let accounts = client.workspace().await.accounts;
    let mut before = Vec::new();
    for entry in accounts.into_iter().filter(|a| a.provider == "claude" && !a.is_first()) {
        let (mut client, mut thread) = Client::with_thread(&path.0, &entry.id, &temp_folder()).await;
        client.exchange(&mut thread, "First").await;
        assert!(thread.items.iter().any(|item| item.kind == ItemKind::AssistantText));
        if let Some(connection) = entry.through {
            let change = ProxyChange::Remove { connection };
            client.call(request::ChangeProxy { change }).await.unwrap();
        } else {
            let change = AccountChange::Remove { account: entry.id };
            client.call(request::ChangeAccount { change }).await.unwrap();
        }
        let send = client.say(thread.id, "No choice yet").await;
        assert!(client.reply(send).await.read::<()>().is_err());
        before.push(thread);
    }
    assert_eq!(before.len(), 2);
    daemon.stop();

    let restarted = Daemon::start(&path, "");
    restarted.listed();
    let mut client = Client::join(&path.0).await;
    let workspace = client.workspace().await;
    assert_eq!(workspace.threads.len(), 2, "{:?}", workspace.not_loaded);
    for saved in before {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(saved.id).await;
        assert_eq!((&thread.agent, &thread.items), (&saved.agent, &saved.items));
        let send = client.say(thread.id, "No choice").await;
        assert!(client.reply(send).await.read::<()>().is_err());

        crate::switching::exchange(&mut client, &mut thread, "test", "Continue").await;
        assert_eq!(thread.agent, "test");
        assert_eq!(thread.items.last().unwrap().text, REPLY);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn the_next_message_in_a_running_thread_uses_the_new_login() {
    use lithium_protocol::{AccountChange, Ended, Streamed};

    let (target, caller) = (SocketPath::new(), SocketPath::new());
    with_claude(&target);
    let (_target, _caller) = paired(&target, &caller);
    let mut client = Client::join_on(&caller.0, "Mac mini").await;
    let change = AccountChange::SetProviderEnabled { provider: "claude".into(), enabled: true };
    client.call(request::ChangeAccount { change }).await.unwrap();
    let mut thread = client.start("claude", &temp_folder()).await;
    client.exchange(&mut thread, "First").await;

    let stream = client.subscribe(request::ProviderLogin { agent: "claude".into() }).await.unwrap();
    loop {
        if let Streamed::End(end) = client.streamed::<request::ProviderLogin>(stream).await {
            assert!(matches!(end, Ended::Completed(_)));
            break;
        }
    }
    client.exchange(&mut thread, "Second").await;

    let replies: Vec<_> =
        thread.items.iter().filter(|i| i.kind == ItemKind::AssistantText).map(|i| i.text.as_str()).collect();
    assert_eq!(replies, ["old", "new"]);
}
