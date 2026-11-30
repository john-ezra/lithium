use super::*;
use crate::store::Store;
use crate::store::tests::TestDirectory;
use lithium_protocol::machines::{self, ReachableBy};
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

    async fn list(&self) -> Vec<Linked> {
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

async fn said_of(machines: &Machines, request: MachinesRequest) -> MachinesAnswer {
    match machines.answer(request, async |_: &str| (0, 0)).await {
        Answered::Said(answer) => answer,
        Answered::Linked(_) => panic!("linked where an answer was due"),
    }
}

/// The machines `answer` lists, each allowed as one that has held no link, so that a list is told from another by
/// what is linked alone.
fn listed(answer: MachinesAnswer) -> Vec<Linked> {
    match answer {
        MachinesAnswer::Machines { machines, .. } => {
            let unlinked = |allowed: machines::Allowed| only_allowed(&allowed.name);
            machines.into_iter().map(|linked| Linked { allowed: linked.allowed.map(unlinked), ..linked }).collect()
        }
        other => panic!("no list: {other:?}"),
    }
}

/// A machine allowed as `name` that has held no link to this one.
fn only_allowed(name: &str) -> machines::Allowed {
    machines::Allowed { name: name.to_owned(), connected: false, last_connected: None }
}

/// Machines this one reaches, at one address each, and machines that only reach it.
fn machines(reaches: &[(&str, SocketAddr)], allowed: &[&str]) -> Vec<Linked> {
    let reached = reaches.iter().map(|(name, address)| Linked {
        reaches: Some(Reached { name: (*name).to_owned(), addresses: vec![*address], off: false, agent_link: false }),
        allowed: None,
    });
    reached.chain(allowed.iter().map(|name| Linked { reaches: None, allowed: Some(only_allowed(name)) })).collect()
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
async fn a_code_pairs_two_daemons_and_each_lists_the_other_as_kept() {
    let (target, caller, address) = paired().await;

    assert_eq!(target.list().await, machines(&[], &["Framework"]));
    assert_eq!(caller.list().await, machines(&[("Mac mini", address)], &[]));
    let again = |daemon: &Daemon| Machines::new(daemon.machines.directory.clone());
    assert_eq!(listed(said_of(&again(&target), MachinesRequest::List).await), machines(&[], &["Framework"]));
    assert_eq!(listed(said_of(&again(&caller), MachinesRequest::List).await), machines(&[("Mac mini", address)], &[]));
}

/// A machine reached before agent links were kept keeps what agents here could do there: its entry, written with no
/// agent link, reads as on.
#[tokio::test]
async fn a_machine_reached_before_agent_links_were_kept_reads_as_linked_for_agents() {
    let daemon = Daemon::new();
    let key = "07".repeat(32);
    let before = format!(
        r#"{{"format":"lithium-reaches","version":1,"machines":[{{"name":"Mac mini","addresses":["192.0.2.7:7300"],"key":"{key}"}}]}}"#
    );
    std::fs::write(daemon.machines.directory.join(files::REACHES), before).unwrap();

    let agent_links: Vec<bool> =
        daemon.list().await.into_iter().map(|linked| linked.reaches.unwrap().agent_link).collect();
    assert_eq!(agent_links, [true]);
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
    assert_eq!(other.list().await, machines(&[("Framework", address)], &[]));
    assert_eq!(target.list().await, machines(&[], &["Framework", "Desktop"]));
    assert_eq!(expiring.list().await, machines(&[], &[]));
}

#[tokio::test]
async fn forgetting_a_machine_takes_it_off_its_list() {
    let (target, caller, _) = paired().await;
    let forget = |name: &str, side| MachinesRequest::Forget { name: name.to_owned(), side, both_ways: false };

    assert_eq!(caller.ask(forget("Mac mini", Side::Reaches)).await, MachinesAnswer::Done);
    assert_eq!(target.ask(forget("Framework", Side::Allowed)).await, MachinesAnswer::Done);

    assert_eq!(caller.list().await, machines(&[], &[]));
    assert_eq!(target.list().await, machines(&[], &[]));
    assert!(matches!(target.ask(forget("Framework", Side::Allowed)).await, MachinesAnswer::Refused { .. }));
}

#[tokio::test]
async fn the_machines_files_are_the_users_alone() {
    let (target, caller, _) = paired().await;
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;

    for (daemon, list) in [(&target, files::ALLOWED), (&caller, files::REACHES)] {
        let directory = daemon.directory.state().join("machines");
        assert_eq!(mode(&directory), 0o700);
        assert_eq!((mode(&directory.join(files::KEY)), mode(&directory.join(list))), (0o600, 0o600));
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
    assert_eq!(target.list().await, machines(&[], &[]));
}
