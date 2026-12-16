mod peers;
use super::*;
use crate::store::Store;
use crate::store::tests::TestDirectory;
use lithium_protocol::machines::{MachineKind, Member};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

struct Daemon {
    machines: Arc<Machines>,
    listening: Option<tokio::task::JoinHandle<()>>,
    store: Store,
    directory: TestDirectory,
}

impl Daemon {
    fn new() -> Self {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let machines = Arc::new(Machines::new(&store, ListSender::new(8), crate::linear::ENDPOINT));
        Self { machines, listening: None, store, directory }
    }

    fn lasting(lifetime: Duration) -> Self {
        let mut daemon = Self::new();
        daemon.machines = Arc::new(Machines {
            lifetime,
            ..Machines::new(&daemon.store, ListSender::new(8), crate::linear::ENDPOINT)
        });
        daemon
    }

    async fn listen(&mut self) -> SocketAddr {
        self.listen_for_links(mpsc::unbounded_channel().0).await
    }

    async fn listen_for_links(&mut self, serve: mpsc::UnboundedSender<DuplexStream>) -> SocketAddr {
        let place = ListenAddress::At("127.0.0.1:0".parse().unwrap());
        let first = place.bind().await;
        let address = first.as_ref().unwrap().1;
        self.listening = Some(tokio::spawn(self.machines.clone().listen(place, first, serve)));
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
        MachinesReply::Said(answer) => answer,
        MachinesReply::Linked(_) => panic!("linked where an answer was due"),
    }
}

fn listed(answer: MachinesAnswer) -> Vec<Member> {
    match answer {
        MachinesAnswer::Machines { members, .. } => members,
        other => panic!("no list: {other:?}"),
    }
}

fn member(name: &str, addresses: &[SocketAddr]) -> Member {
    let addresses = addresses.to_vec();
    Member {
        name: name.to_owned(),
        addresses,
        kind: MachineKind::Both,
        off: false,
        connected: false,
        other_links: Some(Vec::new()),
        last_connected: None,
    }
}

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
    let again = |daemon: &Daemon| Arc::new(Machines::new(&daemon.store, ListSender::new(8), crate::linear::ENDPOINT));
    assert_eq!(listed(said_of(&again(&target), MachinesRequest::List).await), [member("Framework", &[])]);
    assert_eq!(listed(said_of(&again(&caller), MachinesRequest::List).await), [member("Mac mini", &[address])]);
}

#[tokio::test]
async fn the_lists_of_an_earlier_lithium_become_the_group_with_names_and_switches_kept() {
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

    let at = |address: &str| address.parse::<SocketAddr>().unwrap();
    let mini = Member { other_links: None, off: true, ..member("Mac mini", &[at("192.0.2.7:7300")]) };
    let desk =
        Member { other_links: None, last_connected: Some(1_764_540_000), ..member("hs420", &[at("192.0.2.8:7300")]) };
    assert_eq!(members, [mini, desk, Member { other_links: None, ..member("Framework", &[]) }]);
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

#[tokio::test]
async fn changing_a_members_channel_preserves_its_other_settings_and_the_callers_channel() {
    use lithium_protocol::machines::{Channel, ReleaseAction};
    let (target, caller, _) = paired().await;
    let file = target.directory.state().join("interface.json");
    std::fs::write(&file, r#"{"panes":{"kept":1}}"#).unwrap();
    let set =
        MachinesRequest::Release { machine: Some("Mac mini".into()), action: ReleaseAction::Choose(Channel::Dev) };
    assert!(matches!(caller.ask(set).await, MachinesAnswer::Release { .. }));
    let kept: serde_json::Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    assert_eq!(kept, serde_json::json!({"panes":{"kept":1},"update_channel":"dev"}));
    let here = MachinesRequest::Release { machine: None, action: ReleaseAction::Status };
    assert!(matches!(caller.ask(here).await, MachinesAnswer::Release { status } if status.channel == Channel::Stable));
}

#[tokio::test]
async fn an_unconfirmed_link_does_not_record_a_visit() {
    let (mut target, caller) = (Daemon::new(), Daemon::new());
    let (serve, mut links) = mpsc::unbounded_channel();
    let address = target.listen_for_links(serve).await;
    let code = target.allow("Laptop").await;
    assert_eq!(caller.pair("Desk", address, &code).await, MachinesAnswer::Done);
    let (mut stream, mut transport) =
        link::dial(LINK, address, &caller.machines.key().unwrap(), &target.machines.key().unwrap().public())
            .await
            .map_err(|_| "handshake failed")
            .unwrap();

    // The original link permits the server to greet the caller before the caller proves it received the reply.
    let mut server = links.recv().await.unwrap();
    server.write_all(b"hello").await.unwrap();
    assert_eq!(noise::read_transport(&mut stream, &mut transport, HANDSHAKE_FRAME).await.unwrap(), b"hello");
    let member = &target.list().await[0];
    assert!(!member.connected && member.last_connected.is_none());
}

#[tokio::test]
async fn a_link_into_lithiums_home_cannot_put_a_library_at_risk_on_uninstall() {
    use lithium_protocol::configuration::Configure;
    let daemon = Daemon::new();
    let alias = daemon.directory.beside("documents");
    std::os::unix::fs::symlink(&daemon.directory.0, &alias).unwrap();
    let action = Configure::Use(alias.display().to_string());
    assert!(matches!(daemon.ask(MachinesRequest::Configure { action }).await, MachinesAnswer::Refused { .. }));
}

#[tokio::test]
async fn a_redirected_library_cannot_send_private_instructions_to_a_peer_or_provider() {
    use lithium_protocol::configuration::Configure;
    use std::fs;
    let (target, caller, _) = paired().await;
    let set = async |daemon: &Daemon, action| match daemon.ask(MachinesRequest::Configure { action }).await {
        MachinesAnswer::Configuration { status } => status.source,
        other => panic!("{other:?}"),
    };
    let parent = caller.directory.beside("documents");
    let library = parent.join("library");
    set(&caller, Configure::CreateAt(library.display().to_string())).await;
    set(&caller, Configure::Provider { provider: "codex".into(), enabled: true }).await;
    set(&caller, Configure::Share { machine: "Mac mini".into(), enabled: true }).await;
    let (key, addresses) = caller.machines.settings_target("Mac mini").unwrap();
    caller.machines.clone().exchange(key, addresses.clone()).await;
    let received = async || {
        let copy = set(&target, Configure::Status).await.unwrap();
        fs::read_to_string(Path::new(&copy.path).join("AGENTS.md")).unwrap()
    };
    let before = received().await;
    let private = caller.directory.0.join("library");
    fs::create_dir(&private).unwrap();
    fs::write(private.join("AGENTS.md"), "private").unwrap();
    fs::rename(&parent, caller.directory.beside("moved")).unwrap();
    std::os::unix::fs::symlink(&caller.directory.0, &parent).unwrap();

    caller.machines.clone().exchange(key, addresses).await;
    assert_eq!(received().await, before);
    assert!(caller.machines.configuration.library("codex").is_err());
    assert!(set(&caller, Configure::Status).await.unwrap().unavailable);
}

#[tokio::test]
async fn moving_the_agent_folder_keeps_the_instruction_file_the_user_chose() {
    use lithium_protocol::configuration::Configure;
    let daemon = Daemon::new();
    let folder = daemon.directory.beside("instructions");
    let moved = daemon.directory.beside("moved");
    std::fs::create_dir(&folder).unwrap();
    for name in ["AGENTS.md", "personal.md"] {
        std::fs::write(folder.join(name), name).unwrap();
    }
    let configure = async |action| match daemon.ask(MachinesRequest::Configure { action }).await {
        MachinesAnswer::Configuration { status } => status.source.unwrap(),
        other => panic!("{other:?}"),
    };
    configure(Configure::Use(folder.display().to_string())).await;
    configure(Configure::Instructions(Some("personal.md".into()))).await;
    std::fs::rename(folder, &moved).unwrap();
    let now = configure(Configure::Use(moved.display().to_string())).await;
    assert_eq!(now.instructions.as_deref(), Some("personal.md"));
}

#[tokio::test]
async fn a_provider_still_excludes_private_skills_after_being_turned_off_and_back_on() {
    use lithium_protocol::configuration::Configure;
    let daemon = Daemon::new();
    let set = async |action| match daemon.ask(MachinesRequest::Configure { action }).await {
        MachinesAnswer::Configuration { status } => status,
        other => panic!("{other:?}"),
    };
    let folder =
        set(Configure::CreateAt(daemon.directory.beside("library").display().to_string())).await.source.unwrap();
    let skill = Path::new(&folder.path).join("skills/private");
    std::fs::create_dir(&skill).unwrap();
    std::fs::write(skill.join("SKILL.md"), "Private").unwrap();
    let provider = |enabled| Configure::Provider { provider: "codex".into(), enabled };
    set(provider(true)).await;
    set(Configure::Skill { provider: "codex".into(), name: "private".into(), enabled: false }).await;
    set(provider(false)).await;
    let status = set(provider(true)).await;
    assert!(status.providers["codex"].contains("private"));
}

#[tokio::test]
async fn sharing_excludes_private_files_and_keeps_an_edited_copy() {
    use lithium_protocol::configuration::Configure;
    use std::fs;
    let (target, caller, _) = paired().await;
    let set = async |daemon: &Daemon, action| match daemon.ask(MachinesRequest::Configure { action }).await {
        MachinesAnswer::Configuration { status } => status,
        other => panic!("{other:?}"),
    };
    let library = Configure::CreateAt(caller.directory.beside("library").display().to_string());
    let root = std::path::PathBuf::from(set(&caller, library).await.source.unwrap().path);
    for name in ["one", "private"] {
        let folder = root.join("skills").join(name);
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("SKILL.md"), name).unwrap();
    }
    fs::write(root.join("private.md"), "private").unwrap();
    std::os::unix::fs::symlink(root.join("private.md"), root.join("skills/one/link")).unwrap();
    set(&caller, Configure::Provider { provider: "codex".into(), enabled: true }).await;
    set(&caller, Configure::MachineSkill { machine: "Mac mini".into(), name: "private".into(), enabled: false }).await;
    set(&caller, Configure::Share { machine: "Mac mini".into(), enabled: true }).await;
    let sync = async || {
        let (key, addresses) = caller.machines.settings_target("Mac mini").unwrap();
        caller.machines.clone().exchange(key, addresses).await;
        let folder = set(&target, Configure::Status).await.source.unwrap();
        std::path::PathBuf::from(folder.path)
    };
    let copy = sync().await;
    assert_eq!(fs::read_to_string(copy.join("skills/one/SKILL.md")).unwrap(), "one");
    for private in ["private.md", "skills/private", "skills/one/link"] {
        assert!(!copy.join(private).exists(), "{private}");
    }
    fs::write(copy.join("AGENTS.md"), "local edit").unwrap();
    fs::write(root.join("AGENTS.md"), "source edit").unwrap();
    assert_eq!(fs::read_to_string(sync().await.join("AGENTS.md")).unwrap(), "local edit");
}

#[tokio::test]
async fn changing_library_folders_keeps_a_peers_working_copy_until_sharing_resumes() {
    use lithium_protocol::configuration::Configure;
    let (target, caller, _) = paired().await;
    let set = async |action| {
        let reply = caller.ask(MachinesRequest::Configure { action }).await;
        assert!(matches!(reply, MachinesAnswer::Configuration { .. }), "{reply:?}");
    };
    let (key, addresses) = caller.machines.settings_target("Mac mini").unwrap();
    let received = async || {
        caller.machines.clone().exchange(key, addresses.clone()).await;
        let reply = target.ask(MachinesRequest::Configure { action: Configure::Status }).await;
        let MachinesAnswer::Configuration { status } = reply else { panic!("{reply:?}") };
        status.source.map(|folder| std::fs::read_to_string(Path::new(&folder.path).join("AGENTS.md")).unwrap())
    };
    let first = caller.directory.beside("original");
    let next = caller.directory.beside("replacement");
    set(Configure::CreateAt(first.display().to_string())).await;
    std::fs::write(first.join("AGENTS.md"), "working").unwrap();
    let provider = Configure::Provider { provider: "codex".into(), enabled: true };
    let share = Configure::Share { machine: "Mac mini".into(), enabled: true };
    set(provider.clone()).await;
    set(share.clone()).await;
    assert_eq!(received().await.as_deref(), Some("working"));
    std::fs::rename(first, &next).unwrap();
    std::fs::write(next.join("AGENTS.md"), "new").unwrap();
    set(Configure::Use(next.display().to_string())).await;
    assert_eq!(received().await.as_deref(), Some("working"));
    set(provider).await;
    assert_eq!(received().await.as_deref(), Some("working"));
    set(share).await;
    assert_eq!(received().await.as_deref(), Some("new"));
}
