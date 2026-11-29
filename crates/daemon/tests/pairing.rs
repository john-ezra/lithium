//! Two daemons, each a process of its own, pairing over loopback through their own sockets, as `nullcode pair` asks,
//! and a client of one reaching the other's threads over a link, as `nullcode --on` does.

mod client;

use client::{Client, SocketPath, temp_folder};
use nullcode_protocol::machines::{MachinesAnswer, MachinesHello, MachinesRequest, PairingCode, Reached, Side};
use nullcode_protocol::{ItemKind, Writer, decode, encode};
use nullcoded::REPLY;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::SocketAddr;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// A daemon run as a process of this test's, at `path`, listening for other machines at `listen` if it names any.
struct Daemon<'a> {
    path: &'a SocketPath,
    child: Child,
}

impl<'a> Daemon<'a> {
    fn start(path: &'a SocketPath, listen: &str) -> Self {
        // The test agent, which writes nothing, writes in place of the user's provider, whose program would run.
        std::fs::create_dir_all(path.state()).unwrap();
        let writer = Writer { agent: "test".to_owned(), model: None, options: Default::default() };
        std::fs::write(path.state().join("writer.json"), serde_json::to_vec(&writer).unwrap()).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_nullcoded"))
            .env("NULLCODE_STATE_DIR", path.state())
            .env("NULLCODE_HOME", path.home())
            .env("NULLCODE_SOCKET", &path.0)
            .env("NULLCODE_LISTEN", listen)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Self { path, child }
    }

    /// Asks the daemon `request` on a connection of its own, as `nullcode pair` does.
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
    assert_eq!(
        caller.ask(&MachinesRequest::List),
        MachinesAnswer::Machines {
            reaches: vec![Reached { name: "Mac mini".to_owned(), addresses: vec![address] }],
            allowed: Vec::new()
        }
    );
    assert_eq!(
        target.ask(&MachinesRequest::List),
        MachinesAnswer::Machines { reaches: Vec::new(), allowed: vec!["Framework".to_owned()] }
    );
    let logs = [target.stop(), caller.stop()].join("\n");

    let plain = String::from_utf8(encode(&code)).unwrap().trim().trim_matches('"').to_owned();
    let secrets =
        [code.written(), plain.clone(), plain.to_lowercase(), private_key(&target_path), private_key(&caller_path)];
    for secret in secrets {
        assert!(!logs.contains(&secret), "a daemon logged a secret:\n{logs}");
    }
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

    let forget = MachinesRequest::Forget { name: "Framework".to_owned(), side: Side::Allowed };
    assert_eq!(target.ask(&forget), MachinesAnswer::Done);

    assert_eq!(linked.line().await, None);
    let (_, answer) = Client::link(&caller_path.0, "Mac mini").await;
    assert!(matches!(answer, MachinesAnswer::Refused { .. }), "{answer:?}");
}
