// Windows keeps no agent library yet.
#[cfg(unix)]
mod peers;
use super::*;
use crate::store::Store;
use crate::store::tests::TestDirectory;
use lithium_protocol::machines::{MachineKind, Member, PairingGoal, PairingPlan};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::path::Path;
use tokio::sync::mpsc;

pub(super) struct Daemon {
    pub(super) machines: Arc<Machines>,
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

    pub(super) async fn demote(&self, key: PublicKey) {
        self.machines.administer(hub::Change::Kind { key, kind: MachineKind::Worker }).await.unwrap();
    }

    #[cfg(unix)]
    fn without_library() -> Self {
        let mut daemon = Self::new();
        daemon.machines = Arc::new(Machines {
            configuration: Arc::new(library::absent::NoLocalLibrary::default()),
            ..Machines::new(&daemon.store, ListSender::new(8), crate::linear::ENDPOINT)
        });
        daemon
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

    async fn listen_for_links(&mut self, serve: mpsc::UnboundedSender<Channel>) -> SocketAddr {
        let place = ListenAddress::At("127.0.0.1:0".parse().unwrap());
        let first = place.bind().await;
        let address = first.as_ref().unwrap().1;
        self.machines.work.listening(serve);
        self.listening = Some(tokio::spawn(self.machines.clone().listen(place, first)));
        address
    }

    async fn ask(&self, request: MachinesRequest) -> MachinesAnswer {
        said_of(&self.machines, request).await
    }

    async fn allow(&self, name: &str) -> PairingCode {
        self.allow_as(name, MachineKind::Both).await
    }

    async fn allow_as(&self, name: &str, kind: MachineKind) -> PairingCode {
        match self.ask(MachinesRequest::Allow { name: name.to_owned(), kind }).await {
            MachinesAnswer::Code { code, .. } => code,
            other => panic!("no code: {other:?}"),
        }
    }

    async fn pair(&self, name: &str, address: SocketAddr, code: &PairingCode) -> MachinesAnswer {
        self.ask(MachinesRequest::Pair {
            kind: None,
            name: name.to_owned(),
            address,
            alternates: vec![],
            code: code.clone(),
        })
        .await
    }

    fn serving() -> Self {
        Self::serving_links(mpsc::unbounded_channel().0)
    }

    fn serving_links(serve: mpsc::UnboundedSender<Channel>) -> Self {
        let mut daemon = Self::new();
        let place = ListenAddress::At("127.0.0.1:0".parse().unwrap());
        daemon.listening = Some(tokio::spawn(daemon.machines.keep_listening(vec![place], serve)));
        daemon
    }

    async fn review(&self, address: SocketAddr, code: &PairingCode, goal: PairingGoal) -> MachinesRequest {
        let inspect =
            MachinesRequest::InspectPairing { name: "Desktop".into(), address, alternates: vec![], code: code.clone() };
        let MachinesAnswer::Preview { preview } = self.ask(inspect).await else { panic!("no preview") };
        let kind = if goal == PairingGoal::FormHere { MachineKind::Both } else { preview.invited_as.unwrap() };
        let plan = PairingPlan {
            preview: *preview,
            code: Some(code.clone()),
            goal,
            kind,
            invitee: MachineKind::Both,
            lan: false,
        };
        MachinesRequest::ConfirmPairing { plan: Box::new(plan) }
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

pub(super) async fn paired() -> (Daemon, Daemon, SocketAddr) {
    paired_to(Daemon::new()).await
}

async fn paired_to(mut target: Daemon) -> (Daemon, Daemon, SocketAddr) {
    let caller = Daemon::new();
    let address = target.listen().await;
    let code = target.allow("Framework").await;
    assert_eq!(caller.pair("Mac mini", address, &code).await, MachinesAnswer::Done);
    (target, caller, address)
}

#[tokio::test]
async fn resetting_an_override_offline_reveals_the_last_confirmed_edit_to_a_linked_preset() {
    use lithium_protocol::preferences::{Preference, PreferenceAction, ToolCalls};

    let (hub, member, _) = paired().await;
    let key = Preference::ToolCalls;
    let preset = |value: &str| PreferenceAction::Preset { name: "Focused".into(), key, value: Some(value.into()) };
    let ask = |action| MachinesRequest::Preferences { machine: None, action };
    let shown = |answer| match answer {
        MachinesAnswer::Preferences { status } => status.profile.effective().tool_calls.unwrap(),
        other => panic!("preferences unavailable: {other:?}"),
    };
    for action in [
        preset("hide-successful"),
        PreferenceAction::Follow { name: Some("Focused".into()) },
        PreferenceAction::Local { key, value: Some("zen".into()) },
        preset("hide-all"),
    ] {
        shown(member.ask(ask(action)).await);
    }
    drop(hub);
    let restarted = Arc::new(Machines::new(&member.store, ListSender::new(8), crate::linear::ENDPOINT));
    let before = shown(said_of(&restarted, ask(PreferenceAction::Show)).await);
    let reset = shown(said_of(&restarted, ask(PreferenceAction::Local { key, value: None })).await);
    assert_eq!((before, reset), (ToolCalls::Zen, ToolCalls::HideAll));
}

#[tokio::test]
async fn a_restarted_member_keeps_a_deleted_threads_usage_once_even_with_the_hub_and_owner_offline() {
    use crate::usage::{Count, Used};
    use lithium_protocol::{SendId, Tokens};

    let (hub, viewer, address) = paired().await;
    let directory = TestDirectory::new();
    let hour = 3_600_000;
    let id = {
        let store = crate::store::tests::started(&directory);
        let folder = directory.beside("project");
        std::fs::create_dir(&folder).unwrap();
        let folder = lithium_protocol::canonical(folder).unwrap();
        let stored = store
            .create("test", folder.to_str().unwrap(), &crate::store::Origin::default(), SendId::new().unwrap())
            .unwrap();
        let tokens = Tokens { output: 17, ..Tokens::NONE };
        let counts = vec![Count { cost: Some(350), ..Count::of("test", tokens) }];
        assert!(stored.journal.used(&Used { at: hour + 1, provider: "test".into(), counts }));
        store.close();
        stored.thread.id
    };
    let agents = crate::Agents::new().register("test", |_, _| Box::new(crate::TestAgent::default()));
    let git = crate::Git::with_settings("/dev/null");
    let terminals = crate::Terminals::with_shell(["/bin/false"]);
    let owner =
        Arc::new(crate::daemon::Daemon::open(Store::open(&directory.0).unwrap(), agents, git, terminals).unwrap());
    let pair = MachinesRequest::Pair {
        kind: None,
        name: "Hub".into(),
        address,
        alternates: vec![],
        code: hub.allow("Owner").await,
    };
    assert_eq!(said_of(&owner.machines, pair).await, MachinesAnswer::Done);

    let mut changes = viewer.machines.follow_catalogue();
    let mut serving = JoinSet::new();
    serving.spawn(viewer.machines.keep_exchanging());
    serving.spawn(owner.machines.clone().watch_catalogue(Arc::downgrade(&owner)));
    let listings = || viewer.machines.cached_listings().unwrap().into_iter();
    let machine = tokio::time::timeout(Duration::from_secs(20), async {
        let machine = loop {
            if let Some(listing) = listings().find(|l| l.threads.iter().any(|t| t.id == id)) {
                break listing.machine;
            }
            changes.changed().await.unwrap();
        };
        owner.delete(id, false).await.unwrap();
        while !listings().any(|l| l.machine == machine && l.threads.is_empty()) {
            changes.changed().await.unwrap();
        }
        machine
    })
    .await
    .unwrap();
    serving.shutdown().await;
    drop(owner);
    drop(hub);

    let restarted = Machines::new(&viewer.store, ListSender::new(8), crate::linear::ENDPOINT);
    let usage = restarted.cached_usage(&[0, hour]).unwrap().into_iter().find(|u| u.machine == machine).unwrap();
    assert!(usage.confirmed.is_some());
    assert_eq!(usage.threads.iter().map(|p| p.threads).sum::<u64>(), 1);
    let totals: Vec<_> = usage.used.iter().map(|p| (p.period, p.tokens.output, p.cost.unwrap().total())).collect();
    assert_eq!(totals, [(1, 17, 350)]);
    assert!(restarted.cached_listings().unwrap().iter().any(|l| l.machine == machine && l.threads.is_empty()));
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
async fn an_invitation_remains_unused_until_the_current_group_is_approved() {
    let (hub, _first, address) = paired().await;
    let joining = Daemon::serving();
    let code = hub.allow("Laptop").await;
    let stale = joining.review(address, &code, PairingGoal::Join).await;
    assert_eq!(hub.list().await.len(), 1);
    assert!(joining.list().await.is_empty());

    let other = Daemon::new();
    assert_eq!(other.pair("Mac mini", address, &hub.allow("Desktop").await).await, MachinesAnswer::Done);

    assert!(matches!(joining.ask(stale).await, MachinesAnswer::Refused { .. }));
    assert!(joining.list().await.is_empty());
    assert_eq!(hub.list().await.len(), 2);
    let reviewed = joining.review(address, &code, PairingGoal::Join).await;
    let answer = joining.ask(reviewed).await;
    assert!(matches!(answer, MachinesAnswer::Paired { .. }), "{answer:?}");
    assert_eq!(joining.list().await.len(), 3);
    assert!(hub.machines.list().unwrap().codes.is_empty());
}

#[tokio::test]
async fn the_new_machine_can_be_hub_and_admit_a_third_machine_through_the_first() {
    let mut first = Daemon::new();
    let address = first.listen().await;
    let hub = Daemon::serving();
    let code = first.allow_as("Laptop", MachineKind::Worker).await;
    let refused = hub.review(address, &code, PairingGoal::FormHere).await;
    assert!(matches!(hub.ask(refused).await, MachinesAnswer::Refused { .. }));
    assert!(hub.list().await.is_empty() && first.list().await.is_empty());

    let form = hub.review(address, &first.allow("Laptop").await, PairingGoal::FormHere).await;
    let paired = hub.ask(form).await;
    assert!(matches!(paired, MachinesAnswer::Paired { .. }), "{paired:?}");
    assert!(hub.machines.list().unwrap().is_hub);
    assert_eq!(first.machines.list().unwrap().hub, "Laptop");

    let third = Daemon::serving();
    let code = first.allow_as("Worker", MachineKind::Worker).await;
    let join = third.review(address, &code, PairingGoal::Join).await;
    let joined = third.ask(join).await;
    assert!(matches!(joined, MachinesAnswer::Paired { .. }), "{joined:?}");
    assert_eq!(third.machines.list().unwrap().hub, "Laptop");
    assert!(hub.list().await.iter().any(|m| m.name == "Worker" && m.kind == MachineKind::Worker));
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
    let listed = other.list().await;
    assert_eq!(listed.len(), 2);
    assert!(listed.iter().any(|m| m.name == "Framework" && m.addresses == [address]));
    assert_eq!(target.list().await, [member("Framework", &[]), member("Desktop", &[])]);
    assert_eq!(expiring.list().await, []);
}

#[tokio::test]
async fn removing_a_machine_takes_it_out_of_the_group() {
    let (target, caller, _) = paired().await;
    let forget = |name: &str| MachinesRequest::Forget { name: name.to_owned() };

    assert!(matches!(caller.ask(forget("Mac mini")).await, MachinesAnswer::Refused { .. }));
    assert_eq!(target.ask(forget("Framework")).await, MachinesAnswer::Done);
    let (hub, addresses) = caller.machines.settings_target("Mac mini").unwrap();
    caller.machines.clone().exchange(hub, addresses).await;
    assert_eq!(caller.list().await, []);
    assert_eq!(target.list().await, []);
    assert!(matches!(target.ask(forget("Framework")).await, MachinesAnswer::Refused { .. }));
}

#[cfg(unix)]
#[tokio::test]
async fn a_machine_paired_again_ignores_its_previous_removal_notice() {
    let (hub, laptop, address) = paired().await;
    let member_key = laptop.machines.key().unwrap().public();
    let hub_key = hub.machines.key().unwrap().public();
    assert_eq!(hub.ask(MachinesRequest::Forget { name: "Framework".into() }).await, MachinesAnswer::Done);
    let notice = hub.machines.roster().unwrap().told_to(&member_key);
    assert_eq!(notice.permissions.kind(hub_key), None);
    laptop.machines.take(hub_key, notice.clone()).unwrap();
    assert!(laptop.list().await.is_empty());

    let code = hub.allow("Framework").await;
    assert_eq!(laptop.pair("Mac mini", address, &code).await, MachinesAnswer::Done);
    laptop.machines.take(hub_key, notice).unwrap();
    assert_eq!(laptop.list().await, [member("Mac mini", &[address])]);
}

#[cfg(unix)]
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
async fn the_hub_can_reach_a_member_without_a_listener_but_cannot_override_its_switch_for_the_requester() {
    use lithium_protocol::machines::{Channel, ReleaseAction};

    let (hub, target, address) = paired().await;
    let caller = Daemon::new();
    assert_eq!(caller.pair("Hub", address, &hub.allow("Desk").await).await, MachinesAnswer::Done);
    let mut changes = target.machines.follow();
    let mut running = JoinSet::new();
    running.spawn(target.machines.keep_exchanging());
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let members = target.list().await;
            if members.iter().any(|m| m.name == "Desk") && members.iter().any(|m| m.connected) {
                break;
            }
            changes.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    let choose = |channel| MachinesRequest::Release {
        machine: Some("Framework".into()),
        action: ReleaseAction::Choose(channel),
    };
    let here = MachinesRequest::Release { machine: None, action: ReleaseAction::Status };
    assert!(matches!(caller.ask(choose(Channel::Dev)).await, MachinesAnswer::Release { .. }));
    let off = MachinesRequest::Switch { name: "Desk".into(), on: false };
    assert!(matches!(target.ask(off).await, MachinesAnswer::Switched { .. }));
    assert!(matches!(caller.ask(choose(Channel::Stable)).await, MachinesAnswer::Refused { .. }));
    assert!(
        matches!(target.ask(here.clone()).await, MachinesAnswer::Release { status } if status.channel == Channel::Dev)
    );
    assert!(matches!(hub.ask(here).await, MachinesAnswer::Release { status } if status.channel == Channel::Stable));
    running.shutdown().await;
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
    let (mut stream, _transport) =
        link::dial(LINK, address, &caller.machines.key().unwrap(), &target.machines.key().unwrap().public())
            .await
            .map_err(|_| "handshake failed")
            .unwrap();

    // A handshake without an encrypted introduction must never be served or counted.
    stream.shutdown().await.unwrap();
    assert_eq!(stream.read_u8().await.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    assert!(links.try_recv().is_err());
    let member = &target.list().await[0];
    assert!(!member.connected && member.last_connected.is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn setting_up_in_lithiums_home_preserves_existing_guidance_and_private_files() {
    use lithium_protocol::configuration::Configure;
    use std::fs;
    let daemon = Daemon::new();
    let home = &daemon.directory.0;
    fs::write(home.join("CLAUDE.md"), "my guidance").unwrap();
    fs::create_dir_all(home.join("skills/review")).unwrap();
    fs::write(home.join("skills/review/SKILL.md"), "my skill").unwrap();
    fs::write(home.join("userdata/AGENTS.md"), "private").unwrap();
    let action = Configure::CreateAt(home.display().to_string());
    let MachinesAnswer::Configuration { status } =
        daemon.ask(MachinesRequest::Configure { machine: None, action }).await
    else {
        panic!("Cannot set up in an existing Lithium home");
    };
    let folder = status.source.unwrap();
    assert_eq!(folder.instructions.as_deref(), Some("CLAUDE.md"));
    assert_eq!(folder.skills, ["review"]);
    assert_eq!(folder.documents, ["CLAUDE.md"]);
    assert_eq!(fs::read_to_string(home.join("CLAUDE.md")).unwrap(), "my guidance");
    assert_eq!(fs::read_to_string(home.join("skills/review/SKILL.md")).unwrap(), "my skill");
    assert_eq!(fs::read_to_string(home.join("userdata/AGENTS.md")).unwrap(), "private");
}

#[cfg(unix)]
#[tokio::test]
async fn choosing_an_alias_cannot_silently_select_the_daemon_home() {
    use lithium_protocol::configuration::Configure;
    let daemon = Daemon::new();
    let alias = daemon.directory.beside("documents");
    std::os::unix::fs::symlink(&daemon.directory.0, &alias).unwrap();
    let action = Configure::Use(alias.display().to_string());
    assert!(matches!(
        daemon.ask(MachinesRequest::Configure { machine: None, action }).await,
        MachinesAnswer::Refused { .. }
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn a_redirected_library_cannot_expose_private_instructions() {
    use lithium_protocol::configuration::Configure;
    use std::fs;
    let daemon = Daemon::new();
    let parent = daemon.directory.beside("documents");
    let library = parent.join("library");
    let set = async |action| match daemon.ask(MachinesRequest::Configure { machine: None, action }).await {
        MachinesAnswer::Configuration { status } => status.source.unwrap(),
        other => panic!("{other:?}"),
    };
    set(Configure::CreateAt(library.display().to_string())).await;
    let private = daemon.directory.0.join("library");
    fs::create_dir(&private).unwrap();
    fs::write(private.join("AGENTS.md"), "private").unwrap();
    fs::rename(&parent, daemon.directory.beside("moved")).unwrap();
    std::os::unix::fs::symlink(&daemon.directory.0, &parent).unwrap();
    let status = set(Configure::Status).await;
    assert!(status.unavailable && status.documents.is_empty());
}

#[cfg(unix)]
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
    let configure = async |action| match daemon.ask(MachinesRequest::Configure { machine: None, action }).await {
        MachinesAnswer::Configuration { status } => status.source.unwrap(),
        other => panic!("{other:?}"),
    };
    configure(Configure::Use(folder.display().to_string())).await;
    configure(Configure::Instructions(Some("personal.md".into()))).await;
    std::fs::rename(folder, &moved).unwrap();
    let now = configure(Configure::Use(moved.display().to_string())).await;
    assert_eq!(now.instructions.as_deref(), Some("personal.md"));
}

#[test]
fn a_local_network_listener_requires_opt_in_and_never_replaces_explicit_addresses() {
    let lan = vec![ListenAddress::Lan { port: SHARED_PORT }];
    assert!(!reachable::places(&[], false).contains(&lan[0]));
    let service = [ListenAddress::TailscaleAfterKind];
    assert_eq!(reachable::places(&service, false), service);
    assert_eq!(reachable::places(&service, true), lan);
    assert_eq!(reachable::places(&[], true), lan);
    let named = [ListenAddress::Tailscale { port: 7301 }, ListenAddress::At("192.0.2.7:7300".parse().unwrap())];
    assert_eq!(reachable::places(&named, true), named);
}

#[test]
fn connections_in_their_handshake_are_capped_from_one_source_and_in_all_and_freed_as_each_ends() {
    let (handshaking, one) = (Handshaking::default(), IpAddr::from([192, 168, 1, 2]));
    let held: Vec<_> = (0..16).map(|_| handshaking.hold(one).unwrap()).collect();
    assert!(handshaking.hold(one).is_none());
    drop(held);
    let many: Vec<_> = (0..=255).map(|last| handshaking.hold(IpAddr::from([10, 0, 0, last])).unwrap()).collect();
    assert!(handshaking.hold(one).is_none());
    drop(many);
    assert!(lock(&handshaking.0).is_empty());
}

#[test]
fn a_lan_place_takes_a_port_and_answers_only_nearby_machines() {
    assert_eq!(listen_place("lan"), Ok(ListenAddress::Lan { port: SHARED_PORT }));
    assert_eq!(listen_place("lan:0"), Ok(ListenAddress::Lan { port: 0 }));
    assert!(listen_place("lanx").is_err());
    let near = ["192.168.1.2", "10.0.0.5", "127.0.0.1", "100.101.2.3", "169.254.0.9", "8.8.8.8", "100.128.0.1"]
        .map(|ip| nearby(ip.parse().unwrap()));
    assert_eq!(near, [true, true, true, true, true, false, false]);
}

#[tokio::test]
async fn a_demoted_machine_loses_its_existing_work_link_and_cannot_open_another() {
    use super::broker::{READY, THREADS};
    use super::streams::Streams;

    let (serve, mut links) = mpsc::unbounded_channel();
    let hub = Daemon::serving_links(serve);
    let address = loop {
        if let Some(at) = lock(&hub.machines.listening).first().copied() {
            break at;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    // A connection lasts only while its machine can serve the streams the other end opens.
    let (serve, _served) = mpsc::unbounded_channel();
    let caller = Daemon::serving_links(serve);
    assert_eq!(caller.pair("Hub", address, &hub.allow("Laptop").await).await, MachinesAnswer::Done);
    let hub_key = hub.machines.key().unwrap().public();
    caller.machines.clone().exchange(hub_key, vec![address]).await;
    let stale = caller.machines.roster().unwrap().permissions;
    let mut local = caller.machines.link("Hub").await.map_err(|e| e.for_agent()).unwrap().stream;
    let mut remote = links.recv().await.unwrap();
    assert_eq!(remote.admitted(&hub.machines).await.unwrap(), Some(THREADS));
    local.write_all(b"connected").await.unwrap();
    let mut message = [0; 9];
    remote.stream.read_exact(&mut message).await.unwrap();
    assert_eq!(&message, b"connected");
    let change = MachinesRequest::SetKind { machine: Some("Laptop".into()), kind: MachineKind::Worker };
    let answer = hub.ask(change).await;
    assert!(matches!(answer, MachinesAnswer::Kind { kind: MachineKind::Worker, .. }), "{answer:?}");
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), remote.stream.read_u8()).await.unwrap().unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
    // A Worker keeps a connection, to take work on. Open a stream on one with the old full decision, by hand, so
    // that nothing asks the caller to enforce its new role.
    let (mut socket, mut transport) =
        link::dial(LINK, address, &caller.machines.key().unwrap(), &hub_key).await.map_err(|_| "handshake").unwrap();
    exchange::send(&mut socket, &mut transport, &stale).await.unwrap();
    let response = exchange::receive::<permissions::Permissions>(&mut socket, &mut transport).await.unwrap().unwrap();
    assert_eq!(response.kind(caller.machines.key().unwrap().public()), Some(MachineKind::Worker));
    exchange::send(&mut socket, &mut transport, &0u64).await.unwrap();
    noise::write_transport(&mut socket, &mut transport, &[]).await.unwrap();
    assert_eq!(noise::read_transport(&mut socket, &mut transport, HANDSHAKE_FRAME).await.unwrap(), [READY]);
    let (streams, driver) = Streams::pair(true);
    let (network, wire) = tokio::io::duplex(64 * 1024);
    let carrying = tokio::spawn(async move {
        tokio::select! {
            _ = driver.run(wire, |_| Ok(())) => {}
            _ = link::transport(socket, transport, network) => {}
        }
    });
    streams.open().await.unwrap().write_u8(THREADS).await.unwrap();
    let mut reopened = links.recv().await.unwrap();
    assert_eq!(reopened.admitted(&hub.machines).await.unwrap(), None);
    carrying.abort();
}

#[tokio::test]
async fn a_returning_member_can_learn_a_demotion_from_another_peer_while_the_hub_is_offline() {
    let (hub, returning, address) = paired().await;
    let mut relay = Daemon::new();
    let relay_at = relay.listen().await;
    assert_eq!(relay.pair("Hub", address, &hub.allow("Relay").await).await, MachinesAnswer::Done);
    let worker = Daemon::new();
    assert_eq!(worker.pair("Hub", address, &hub.allow("Build").await).await, MachinesAnswer::Done);
    let build = worker.machines.key().unwrap().public();
    let chief = hub.machines.key().unwrap().public();
    returning.machines.clone().exchange(chief, vec![address]).await;
    let stale = returning.machines.roster().unwrap();
    assert!(stale.full(build));
    let change = MachinesRequest::SetKind { machine: Some("Build".into()), kind: MachineKind::Worker };
    assert!(matches!(hub.ask(change).await, MachinesAnswer::Kind { .. }));
    relay.machines.clone().exchange(chief, vec![address]).await;
    assert!(relay.machines.list().unwrap().trust.pending.iter().any(|name| name == "Build"));
    worker.machines.clone().exchange(chief, vec![address]).await;
    assert!(worker.machines.list().unwrap().trust.pending.is_empty());
    relay.machines.clone().exchange(chief, vec![address]).await;
    assert!(!relay.machines.list().unwrap().trust.pending.iter().any(|name| name == "Build"));
    drop(hub);
    returning.machines.clone().exchange(relay.machines.key().unwrap().public(), vec![relay_at]).await;
    let restarted = Machines::new(&returning.store, ListSender::new(8), crate::linear::ENDPOINT);
    assert!(restarted.roster().unwrap().worker(build));
    restarted.take(build, stale.shared()).unwrap();
    assert!(restarted.roster().unwrap().worker(build));
}

#[tokio::test]
async fn a_verified_hub_move_supersedes_a_later_edit_on_a_restored_former_hub() {
    let (hub, successor, _) = paired().await;
    let chief = hub.machines.key().unwrap().public();
    let next = successor.machines.key().unwrap().public();
    let mut moved = hub.machines.roster().unwrap();
    let mut restored = moved.clone();
    let group = moved.group_id().unwrap();
    hub.machines
        .retire(moved.authority_mut(chief).unwrap(), next, successor.machines.verifier(&group).unwrap())
        .unwrap();
    moved.is_kind(chief, MachineKind::Worker);
    successor.machines.publish_permissions(&mut moved, next).unwrap();
    for kind in [MachineKind::Controller, MachineKind::Both] {
        restored.is_kind(next, kind);
        hub.machines.publish_permissions(&mut restored, chief).unwrap();
    }
    let old = restored.permissions.clone();
    restored.apply_permissions(chief, &moved.permissions).unwrap();
    assert_eq!(restored.hub(), Some(next));
    assert!(restored.worker(chief));
    restored.apply_permissions(chief, &old).unwrap();
    assert!(restored.worker(chief));
}

#[tokio::test]
async fn a_machine_that_missed_a_hub_move_accepts_its_signed_removal_from_the_successor() {
    let (hub, returning, address) = paired().await;
    let successor = Daemon::serving();
    let next = successor.machines.key().unwrap().public();
    let chief = hub.machines.key().unwrap().public();
    assert_eq!(successor.pair("Hub", address, &hub.allow("Server").await).await, MachinesAnswer::Done);
    successor.machines.clone().exchange(chief, vec![address]).await;
    returning.machines.clone().exchange(chief, vec![address]).await;
    let (_, addresses) = hub.machines.settings_target("Server").unwrap();
    let moved = hub
        .ask(MachinesRequest::Hub { action: lithium_protocol::machines::HubAction::Move { name: "Server".into() } })
        .await;
    assert!(matches!(moved, MachinesAnswer::Hub { .. }), "{moved:?}");
    drop(hub);
    assert_eq!(successor.ask(MachinesRequest::Forget { name: "Framework".into() }).await, MachinesAnswer::Done);
    assert_eq!(returning.machines.roster().unwrap().hub(), Some(chief));
    returning.machines.clone().exchange(next, addresses).await;
    assert!(returning.machines.roster().unwrap().hub().is_none());
}

#[tokio::test]
async fn only_an_authentic_disagreement_suspends_work_until_the_hub_resolves_it() {
    let (hub, member, address) = paired().await;
    let own = member.machines.key().unwrap().public();
    let chief = hub.machines.key().unwrap().public();
    let mut alternate = hub.machines.roster().unwrap();
    alternate.is_kind(own, MachineKind::Worker);
    hub.machines.publish_permissions(&mut alternate, chief).unwrap();
    let mut data = serde_json::to_value(&alternate.permissions).unwrap();
    data["records"][0]["decision"]["revision"] = 999.into();
    let fabricated: permissions::Permissions = serde_json::from_value(data).unwrap();
    assert!(member.machines.change(|r| r.apply_permissions(own, &fabricated)).is_err());
    assert!(member.machines.roster().unwrap().full(own));

    // The restored hub made two edits from its backup. The other history contains a demotion.
    for kind in [MachineKind::Controller, MachineKind::Both] {
        let change = MachinesRequest::SetKind { machine: Some("Framework".into()), kind };
        assert!(matches!(hub.ask(change).await, MachinesAnswer::Kind { .. }));
    }
    let mut later = hub.machines.roster().unwrap();
    later.is_kind(own, MachineKind::Controller);
    hub.machines.publish_permissions(&mut later, chief).unwrap();
    member.machines.change(|r| r.apply_permissions(own, &alternate.permissions)).unwrap();
    member.machines.clone().exchange(chief, vec![address]).await;
    assert!(hub.machines.list().unwrap().trust.conflict);
    // An offline peer brings back a still higher revision, written before the disagreement.
    member.machines.change(|r| r.apply_permissions(own, &later.permissions)).unwrap();
    let restarted = Arc::new(Machines::new(&member.store, ListSender::new(8), crate::linear::ENDPOINT));
    let conflicted = restarted.roster().unwrap();
    assert!(!conflicted.full(own) && !conflicted.reviewed());
    restarted.clone().exchange(chief, vec![address]).await;
    assert!(!restarted.roster().unwrap().reviewed());
    assert!(hub.machines.list().unwrap().can_review_group());
    let recovered = Machines::new(&hub.store, ListSender::new(8), crate::linear::ENDPOINT);
    let pending = recovered.roster().unwrap();
    assert!(!pending.reviewed() && !pending.full(own));
    let roles = [(chief.member_id(), MachineKind::Both), (own.member_id(), MachineKind::Worker)];
    recovered.review_group(pending.group_id().unwrap(), roles.into()).unwrap();
    // A machine that missed the review can check a later decision on its own.
    let mut reviewed = recovered.roster().unwrap();
    reviewed.is_kind(chief, MachineKind::Controller);
    recovered.publish_permissions(&mut reviewed, chief).unwrap();
    later.apply_permissions(chief, &reviewed.permissions).unwrap();
    assert!(later.worker(own));
    restarted.clone().exchange(chief, vec![address]).await;
    assert!(restarted.roster().unwrap().worker(own));
}

#[tokio::test]
async fn a_worker_cannot_use_a_full_members_sync_requests_or_reclaim_its_former_role() {
    use super::exchange::{Answer, Request, ask_direct};
    use super::management::{Management, Route};
    use lithium_protocol::machines::{Channel, ReleaseAction};

    let (hub, member, address) = paired().await;
    let peer = member.machines.key().unwrap();
    let hub_key = hub.machines.key().unwrap().public();
    let earlier = member.machines.roster().unwrap().told_to(&hub_key);
    hub.demote(peer.public()).await;
    let group = hub.machines.roster().unwrap().group_id().unwrap();
    let route = serde_json::json!({ "group": group, "hub": hub_key, "origin": peer.public(), "target": hub_key });
    let route: Route = serde_json::from_value(route).unwrap();
    let manage = |action| Request::Manage { route, action };

    // Send the old full member's requests directly over its authenticated connection.
    let ask = async |request: Request| ask_direct(&peer, &hub_key, vec![address], &request).await;
    assert!(matches!(ask(Request::Roster(Box::new(earlier))).await, Ok(Answer::Roster(_))));
    for request in [
        Request::Release { action: ReleaseAction::Choose(Channel::Dev) },
        manage(Management::Release(ReleaseAction::Choose(Channel::Dev))),
        manage(Management::Startup(None)),
        manage(Management::PersonalSkills),
        manage(Management::Configure(lithium_protocol::configuration::Configure::Inspect)),
        Request::Library { packet: Box::default() },
        Request::Linear(Default::default()),
        Request::Hub {
            operation: Box::new(hub::Operation::Change {
                group,
                change: hub::Change::Kind { key: peer.public(), kind: MachineKind::Both },
            }),
        },
    ] {
        assert!(ask(request).await.is_err());
    }
    // A project's requests travel on a work stream, which a Worker may open. Each answers to its caller's role too.
    let inspect = lithium_protocol::environment::EnvironmentAction::Inspect;
    for request in [
        serde_json::json!({ "Environment": { "project": 1, "action": inspect } }),
        serde_json::json!({ "EnvironmentStatus": { "project": 1, "expected": projects::environment::Sharing::default() } }),
    ] {
        let (mut asking, serving) = tokio::io::duplex(64 * 1024);
        asking.write_all(&lithium_protocol::encode(&request)).await.unwrap();
        hub.machines.serve_project(peer.public(), serving).await.unwrap();
        assert_eq!(asking.read_to_end(&mut Vec::new()).await.unwrap(), 0);
    }
    let status = MachinesRequest::Release { machine: None, action: ReleaseAction::Status };
    assert!(matches!(hub.ask(status).await, MachinesAnswer::Release { status } if status.channel == Channel::Stable));
}

#[tokio::test]
async fn upgrading_preserves_pairings_and_pauses_remote_work_until_the_hub_reviews_every_role() {
    let (hub, member, address) = paired().await;
    let chief = hub.machines.key().unwrap().public();
    let peer = member.machines.key().unwrap().public();
    let group = hub.machines.roster().unwrap().group_id().unwrap();
    // Earlier group files have a pinned hub and no signed roles.
    for daemon in [&hub, &member] {
        let mut roster = daemon.machines.roster().unwrap();
        roster.permissions = Default::default();
        roster.awaiting.clear();
        files::write_group(&daemon.machines.directory, &roster).unwrap();
    }
    assert!(member.machines.link("Mac mini").await.is_err_and(|why| !why.lasting()));
    let roles = [(chief.member_id(), MachineKind::Both), (peer.member_id(), MachineKind::Worker)];
    assert!(hub.machines.review_group(group, roles.clone().into()).is_err());
    member.machines.clone().exchange(chief, vec![address]).await;
    assert!(hub.machines.review_group(group, [roles[0].clone()].into()).is_err());
    hub.machines.review_group(group, roles.into()).unwrap();
    assert_eq!(hub.machines.list().unwrap().trust.pending, ["Framework"]);
    member.machines.clone().exchange(chief, vec![address]).await;
    assert!(hub.machines.list().unwrap().trust.pending.is_empty());
    assert!(member.machines.roster().unwrap().worker(peer));
    assert!(member.machines.link("Mac mini").await.is_err_and(|why| why.lasting()));
}
