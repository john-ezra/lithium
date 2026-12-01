use super::*;
use crate::store::Store;
use crate::store::tests::TestDirectory;
use lithium_protocol::machines::{Member, ReachableBy};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use tokio::io::AsyncReadExt;

/// One daemon's machines, on a state directory of its own, listening at a loopback port the system picked if it was
/// started so.
struct Daemon {
    machines: Arc<Machines>,
    listening: Option<tokio::task::JoinHandle<()>>,
    _store: Store,
    directory: TestDirectory,
}

impl Daemon {
    fn new() -> Self {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let machines = Arc::new(Machines::new(store.machines().to_owned()));
        Self { machines, listening: None, _store: store, directory }
    }

    /// A daemon whose codes are good for `lifetime`.
    fn lasting(lifetime: Duration) -> Self {
        let mut daemon = Self::new();
        daemon.machines = Arc::new(Machines { lifetime, ..Machines::new(daemon.machines.directory.clone()) });
        daemon
    }

    /// Listens at a loopback port the system picks, and returns where.
    async fn listen(&mut self) -> SocketAddr {
        let (serve, _) = mpsc::unbounded_channel();
        let place = Listen::At("127.0.0.1:0".parse().unwrap());
        let first = place.bind().await;
        let address = first.as_ref().unwrap().1;
        self.listening = Some(tokio::spawn(self.machines.clone().listen(place, first, serve, std::future::pending())));
        address
    }

    async fn ask(&self, request: MachinesRequest) -> MachinesAnswer {
        said_of(&self.machines, request).await
    }

    async fn allow(&self, name: &str) -> PairingCode {
        match self.ask(MachinesRequest::Allow { name: name.to_owned() }).await {
            MachinesAnswer::Code { code, .. } => code,
            other => panic!("no code: {other:?}"),
        }
    }

    async fn pair(&self, name: &str, address: SocketAddr, code: &PairingCode) -> MachinesAnswer {
        self.ask(MachinesRequest::Pair { name: name.to_owned(), address, code: code.clone() }).await
    }

    async fn list(&self) -> Vec<Member> {
        listed(self.ask(MachinesRequest::List).await)
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Some(listening) = &self.listening {
            listening.abort();
        }
    }
}

async fn said_of(machines: &Arc<Machines>, request: MachinesRequest) -> MachinesAnswer {
    match machines.answer(request, async |_: &str| (0, 0)).await {
        Answered::Said(answer) => answer,
        Answered::Linked(_) => panic!("linked where an answer was due"),
    }
}

/// The members `answer` lists.
fn listed(answer: MachinesAnswer) -> Vec<Member> {
    match answer {
        MachinesAnswer::Machines { members, .. } => members,
        other => panic!("no list: {other:?}"),
    }
}

/// A member named `name`, dialed at `addresses`, switched on, with no agent link, never connected.
fn member(name: &str, addresses: &[SocketAddr]) -> Member {
    let addresses = addresses.to_vec();
    Member {
        name: name.to_owned(),
        addresses,
        listens_nowhere: false,
        off: false,
        agent_link: false,
        connected: false,
        last_connected: None,
    }
}

/// A target that made a code for "Framework", listening, and a caller that paired with it as "Mac mini".
async fn paired() -> (Daemon, Daemon, SocketAddr) {
    let (mut target, caller) = (Daemon::new(), Daemon::new());
    let address = target.listen().await;
    let code = target.allow("Framework").await;
    assert_eq!(caller.pair("Mac mini", address, &code).await, MachinesAnswer::Done);
    (target, caller, address)
}

#[tokio::test]
async fn a_code_makes_two_daemons_one_group_and_each_lists_the_other_as_kept() {
    let (target, caller, address) = paired().await;

    assert_eq!(target.list().await, [member("Framework", &[])]);
    assert_eq!(caller.list().await, [member("Mac mini", &[address])]);
    let again = |daemon: &Daemon| Arc::new(Machines::new(daemon.machines.directory.clone()));
    assert_eq!(listed(said_of(&again(&target), MachinesRequest::List).await), [member("Framework", &[])]);
    assert_eq!(listed(said_of(&again(&caller), MachinesRequest::List).await), [member("Mac mini", &[address])]);
}

/// The two lists an earlier Lithium kept become the roster with nothing done by the user: every machine in either a
/// member, under the name this daemon had for it, the one it was reached by where it had both, with its switch, its
/// agent link, read as on where the list predates it, and when it last connected kept, and a machine only allowed a
/// member that cannot be dialed. The lists are left as they were.
#[tokio::test]
async fn the_lists_of_an_earlier_lithium_become_the_group_with_names_switches_and_agent_links_kept() {
    let daemon = Daemon::new();
    let directory = &daemon.machines.directory;
    let (mini, desk, laptop) = ("07".repeat(32), "08".repeat(32), "09".repeat(32));
    let reaches = format!(
        r#"{{"format":"lithium-reaches","version":1,"machines":[{{"name":"Mac mini","addresses":["192.0.2.7:7300"],"key":"{mini}","off":true,"agent_link":false}},{{"name":"hs420","addresses":["192.0.2.8:7300"],"key":"{desk}"}}]}}"#
    );
    let allowed = format!(
        r#"{{"format":"lithium-allowed","version":1,"machines":[{{"name":"Desk","key":"{desk}","access":"full_control","last_connected":1764540000}},{{"name":"Framework","key":"{laptop}","access":"full_control"}}]}}"#
    );
    std::fs::write(directory.join(files::REACHES), &reaches).unwrap();
    std::fs::write(directory.join(files::ALLOWED), &allowed).unwrap();

    let members = daemon.list().await;
    let off = MachinesRequest::SetAgentLink { from: None, to: Some("hs420".to_owned()), on: false };
    let turned = said_of(&daemon.machines, off).await;
    assert!(matches!(turned, MachinesAnswer::AgentLinks { .. }), "{turned:?}");
    let kept = daemon.list().await;

    let at = |address: &str| address.parse::<SocketAddr>().unwrap();
    let mini = Member { off: true, ..member("Mac mini", &[at("192.0.2.7:7300")]) };
    let desk =
        Member { agent_link: true, last_connected: Some(1_764_540_000), ..member("hs420", &[at("192.0.2.8:7300")]) };
    assert_eq!(members, [mini.clone(), desk.clone(), member("Framework", &[])]);
    assert_eq!(kept, [mini, Member { agent_link: false, ..desk }, member("Framework", &[])]);
    let read = |name| std::fs::read_to_string(directory.join(name)).unwrap();
    assert_eq!((read(files::REACHES), read(files::ALLOWED)), (reaches, allowed));
}

#[tokio::test]
async fn a_wrong_a_used_and_an_expired_code_each_pair_nothing() {
    let (target, _caller, address) = paired().await;
    let other = Daemon::new();
    let wrong = PairingCode::from_bytes([7; 16]);
    let _waiting = target.allow("Laptop").await;
    let mut expiring = Daemon::lasting(Duration::ZERO);
    let expiring_address = expiring.listen().await;
    let expired = expiring.allow("Laptop").await;
    let used = target.allow("Desktop").await;
    assert_eq!(other.pair("Framework", address, &used).await, MachinesAnswer::Done);

    let refusals = [
        other.pair("Elsewhere", address, &wrong).await,
        other.pair("Framework again", address, &used).await,
        other.pair("Expiring", expiring_address, &expired).await,
    ];

    for refusal in refusals {
        assert!(matches!(refusal, MachinesAnswer::Refused { .. }), "{refusal:?}");
    }
    assert_eq!(other.list().await, [member("Framework", &[address])]);
    assert_eq!(target.list().await, [member("Framework", &[]), member("Desktop", &[])]);
    assert_eq!(expiring.list().await, []);
}

#[tokio::test]
async fn removing_a_machine_takes_it_out_of_the_group() {
    let (target, caller, _) = paired().await;
    let forget = |name: &str| MachinesRequest::Forget { name: name.to_owned() };

    assert_eq!(caller.ask(forget("Mac mini")).await, MachinesAnswer::Done);
    assert_eq!(target.ask(forget("Framework")).await, MachinesAnswer::Done);

    assert_eq!(caller.list().await, []);
    assert_eq!(target.list().await, []);
    assert!(matches!(target.ask(forget("Framework")).await, MachinesAnswer::Refused { .. }));
}

#[tokio::test]
async fn the_machines_files_are_the_users_alone() {
    let (target, caller, _) = paired().await;
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;

    for daemon in [&target, &caller] {
        let directory = daemon.directory.state().join("machines");
        assert_eq!(mode(&directory), 0o700);
        assert_eq!((mode(&directory.join(files::KEY)), mode(&directory.join(files::GROUP))), (0o600, 0o600));
    }
}

/// Setting that nobody can reach the machine ends every connection another machine opened, at whatever stage: a link that has sent only its first byte, and a pairing by code part way through its handshake,
/// which then keeps nothing, however it goes on.
#[tokio::test]
async fn set_to_be_reached_by_nobody_a_machine_ends_every_connection_it_accepted_and_keeps_no_pairing_from_one() {
    let target = Daemon::new();
    let (serve, _served) = mpsc::unbounded_channel();
    let _running =
        tokio::spawn(target.machines.keep_listening(vec![Listen::At("127.0.0.1:0".parse().unwrap())], serve));
    let set = |by| target.ask(MachinesRequest::SetReachability { by });
    let MachinesAnswer::Reachability { listening, .. } = set(ReachableBy::Code).await else { panic!("not listening") };
    let code = target.allow("Framework").await;
    let own = PrivateKey::generate().unwrap();
    let mut pairing = TcpStream::connect(listening[0]).await.unwrap();
    let mut handshake = noise::handshake(PAIRING, &own, &pre_shared_key(&code), true).unwrap();
    pairing.write_all(&[PAIRING]).await.unwrap();
    write_handshake(&mut pairing, &mut handshake).await.unwrap();
    read_handshake(&mut handshake, &read_frame(&mut pairing, HANDSHAKE_FRAME).await.unwrap()).unwrap();
    let mut link = TcpStream::connect(listening[0]).await.unwrap();
    link.write_all(&[LINK]).await.unwrap();

    let nowhere = MachinesAnswer::Reachability { by: ReachableBy::Nobody, listening: Vec::new() };
    assert_eq!(set(ReachableBy::Nobody).await, nowhere);

    for stream in [&mut pairing, &mut link] {
        // Well within HANDSHAKE_WITHIN, after which an unfinished connection ends however the setting stands.
        let read = tokio::time::timeout(HANDSHAKE_WITHIN / 5, stream.read(&mut [0; 1])).await;
        assert!(matches!(read, Ok(Ok(0) | Err(_))), "{read:?}");
    }
    let _ = write_handshake(&mut pairing, &mut handshake).await;
    assert!(read_frame(&mut pairing, HANDSHAKE_FRAME).await.is_err());
    assert_eq!(target.list().await, []);
}
