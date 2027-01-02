use super::{Daemon, MachineAccess, MachinesAnswer, MachinesRequest, WorkSwitches, paired, paired_to};
use lithium_protocol::configuration::{
    Configuration, Configure, PeerPlan, ResolutionChoice, Resolve, SkillDistribution, SkillSelection,
};
use std::fs;
use std::path::PathBuf;

impl Daemon {
    async fn configure(&self, action: Configure) -> Box<Configuration> {
        match self.ask(MachinesRequest::Configure { machine: None, action }).await {
            MachinesAnswer::Configuration { status } => status,
            _ => panic!("Could not configure library"),
        }
    }

    pub(super) async fn create_library(&self) -> PathBuf {
        let root = self.directory.beside("library");
        self.configure(Configure::CreateAt(root.display().to_string())).await;
        root
    }

    async fn share(&self, skills: SkillSelection) {
        self.share_as(skills, false).await;
    }

    async fn share_as(&self, skills: SkillSelection, receive_only: bool) {
        let source = self.configure(Configure::Status).await.source.unwrap();
        self.configure(Configure::Peers {
            folder: source.path,
            instructions: source.instructions,
            plan: Some(PeerPlan { skills, receive_only }),
        })
        .await;
    }

    async fn review_distribution(&self, desired: SkillDistribution) -> Configure {
        let report = self.configure(Configure::Inspect).await.report.unwrap();
        let mut change = report.review_distribution().unwrap();
        change.desired = desired;
        Configure::Distribute(Box::new(change))
    }

    pub(super) async fn distribute(&self, desired: SkillDistribution) {
        self.configure(self.review_distribution(desired).await).await;
    }

    async fn sync(&self, name: &str) {
        let (key, addresses) = self.machines.settings_target(name).unwrap();
        self.machines.clone().exchange(key, addresses).await;
    }
}

#[tokio::test]
async fn a_stale_review_cannot_enable_a_machine_for_a_replacement_library() {
    let (hub, member, _) = paired().await;
    hub.create_library().await;
    let source = hub.machines.key().unwrap().public().member_id();
    let enabled = [source.clone(), member.machines.key().unwrap().public().member_id()].into();
    let both = SkillDistribution { source: Some(source.clone()), enabled };
    let alone = SkillDistribution { source: Some(source.clone()), enabled: [source].into() };
    member.distribute(alone.clone()).await;
    let old_review = member.review_distribution(both).await;
    hub.distribute(Default::default()).await;
    let replacement = hub.directory.beside("replacement");
    hub.configure(Configure::CreateAt(replacement.display().to_string())).await;
    fs::write(replacement.join("AGENTS.md"), "private").unwrap();
    hub.distribute(alone).await;

    let result = member.ask(MachinesRequest::Configure { machine: None, action: old_review }).await;
    member.sync("Mac mini").await;
    assert!(!member.store.home().path().join("AGENTS.md").exists());
    assert!(matches!(result, MachinesAnswer::Refused { .. }));
}

#[tokio::test]
async fn choosing_a_library_on_a_member_leaves_the_callers_library_in_place() {
    let (target, caller, _) = paired().await;
    let here = caller.create_library().await;
    let there = target.directory.beside("agent config");
    fs::create_dir(&there).unwrap();
    let action = Configure::Use(there.display().to_string());
    let request = MachinesRequest::Configure { machine: Some("Mac mini".into()), action };
    assert!(matches!(caller.ask(request).await, MachinesAnswer::Configuration { .. }));
    assert_eq!(
        PathBuf::from(caller.configure(Configure::Status).await.source.unwrap().path),
        here.canonicalize().unwrap()
    );
    assert_eq!(
        PathBuf::from(target.configure(Configure::Status).await.source.unwrap().path),
        there.canonicalize().unwrap()
    );
}

#[tokio::test]
async fn a_disconnected_member_cannot_still_report_its_library_as_current() {
    let (hub, laptop, _) = paired().await;
    let file = hub.create_library().await.join("AGENTS.md");
    laptop.create_library().await;
    hub.share(SkillSelection::All).await;
    laptop.share(SkillSelection::All).await;
    let mut changes = hub.machines.follow();
    let mut connected = async |expected| {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while hub.list().await[0].connected != expected {
                changes.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
    };
    let mut running = tokio::task::JoinSet::new();
    running.spawn(laptop.machines.keep_exchanging());
    connected(true).await;
    let opened = std::time::Instant::now();
    laptop.sync("Mac mini").await;
    let status = async || hub.configure(Configure::Status).await.peers.unwrap().machines.remove(0).status;
    assert_eq!(status().await, "Current");
    running.shutdown().await;
    connected(false).await;
    fs::write(file, "New instructions").unwrap();
    // The hub can still be reading a report as the link that brought it closes.
    let [hub_key, laptop_key] = [&hub, &laptop].map(|daemon| daemon.machines.key().unwrap().public());
    let report = laptop.machines.library_packet(hub_key, opened, None).await.unwrap();
    hub.machines.library_packet(laptop_key, opened, Some(report)).await.unwrap();
    assert_eq!(status().await, "Offline");
}

#[tokio::test]
async fn offline_edits_of_different_files_in_one_skill_keep_both_working_versions() {
    let (desk, laptop, _) = paired().await;
    let left = desk.create_library().await.join("skills/review");
    let right = laptop.create_library().await.join("skills/review");
    fs::create_dir(&left).unwrap();
    fs::write(left.join("SKILL.md"), "initial").unwrap();
    fs::write(left.join("run"), "first").unwrap();
    desk.share(SkillSelection::All).await;
    laptop.share(SkillSelection::All).await;
    laptop.sync("Mac mini").await;
    fs::write(left.join("SKILL.md"), "new instructions").unwrap();
    fs::write(right.join("run"), "new script").unwrap();
    laptop.sync("Mac mini").await;
    assert!(!desk.configure(Configure::Status).await.peers.unwrap().issues.is_empty());
    assert_eq!(fs::read_to_string(left.join("run")).unwrap(), "first");
    assert_eq!(fs::read_to_string(right.join("SKILL.md")).unwrap(), "initial");
    assert_eq!(fs::read_to_string(left.join("SKILL.md")).unwrap(), "new instructions");
    assert_eq!(fs::read_to_string(right.join("run")).unwrap(), "new script");
}

async fn competing_documents() -> (Daemon, Daemon, PathBuf, PathBuf) {
    let (desk, laptop, _) = paired().await;
    let left = desk.create_library().await.join("AGENTS.md");
    let right = laptop.create_library().await.join("AGENTS.md");
    fs::write(&left, "desk").unwrap();
    fs::write(&right, "laptop").unwrap();
    desk.share(SkillSelection::All).await;
    laptop.share(SkillSelection::All).await;
    laptop.sync("Mac mini").await;
    (desk, laptop, left, right)
}

fn resolve(action: Resolve) -> Configure {
    Configure::Resolve(Box::new(action))
}

#[tokio::test]
async fn a_forwarded_review_does_not_send_unpublished_file_excerpts_through_the_hub() {
    let (hub, source, _, _) = competing_documents().await;
    let viewer = Daemon::new();
    let address = source.list().await[0].addresses[0];
    assert_eq!(viewer.pair("Hub", address, &hub.allow("Viewer").await).await, MachinesAnswer::Done);
    source.sync("Mac mini").await;
    let action = resolve(Resolve::Review("instructions".into()));
    let local = source.configure(action.clone()).await.conflict.unwrap();
    assert!(!local.files[0].values.is_empty());

    let mut running = tokio::task::JoinSet::new();
    running.spawn(source.machines.keep_exchanging());
    let review = MachinesRequest::Configure { machine: Some("Framework".into()), action };
    let MachinesAnswer::Configuration { status } = viewer.ask(review).await else { panic!("review unavailable") };
    let remote = status.conflict.unwrap();
    assert_eq!(remote.key, local.key);
    assert!(remote.files[0].values.is_empty());
    running.shutdown().await;
}

#[tokio::test]
async fn keeping_the_local_version_retires_both_histories_even_though_its_bytes_are_unchanged() {
    let (desk, laptop, left, right) = competing_documents().await;
    let review = resolve(Resolve::Review("instructions".into()));
    let key = desk.configure(review).await.conflict.unwrap().key;
    let choice = resolve(Resolve::Preview { key, choice: ResolutionChoice::Local });
    let preview = desk.configure(choice).await.conflict.unwrap().preview.unwrap();
    desk.configure(resolve(Resolve::Accept(preview))).await;
    laptop.sync("Mac mini").await;
    assert_eq!(fs::read_to_string(&right).unwrap(), "desk");
    fs::write(right, "following edit").unwrap();
    laptop.sync("Mac mini").await;
    assert_eq!(fs::read_to_string(left).unwrap(), "following edit");
}

#[tokio::test]
async fn an_edited_merge_cannot_be_published_with_approval_of_an_earlier_draft() {
    let (desk, _laptop, left, _) = competing_documents().await;
    let review = resolve(Resolve::Review("instructions".into()));
    let key = desk.configure(review).await.conflict.unwrap().key;
    let prepared = desk.configure(resolve(Resolve::Prepare(key.clone()))).await.conflict.unwrap();
    let proposal = PathBuf::from(prepared.workspace.unwrap()).join("merged/AGENTS.md");
    fs::write(&proposal, "reviewed").unwrap();
    let choice = resolve(Resolve::Preview { key, choice: ResolutionChoice::Merged });
    let preview = desk.configure(choice).await.conflict.unwrap().preview.unwrap();
    fs::write(&proposal, "unseen").unwrap();
    let action = resolve(Resolve::Accept(preview));
    assert!(matches!(
        desk.ask(MachinesRequest::Configure { machine: None, action }).await,
        MachinesAnswer::Refused { .. }
    ));
    assert_eq!(fs::read_to_string(left).unwrap(), "desk");
    assert_eq!(fs::read_to_string(proposal).unwrap(), "unseen");
}

#[tokio::test]
async fn the_hub_keeps_excluded_skills_for_members_that_select_them_later() {
    let (hub, source, address) = paired().await;
    let reader = Daemon::new();
    assert_eq!(reader.pair("hub", address, &hub.allow("reader").await).await, MachinesAnswer::Done);
    let hub_root = hub.create_library().await;
    let origin = source.create_library().await;
    let copy = reader.create_library().await;
    for name in ["extra", "review", "private"] {
        let skill = origin.join("skills").join(name);
        fs::create_dir(&skill).unwrap();
        fs::write(skill.join("SKILL.md"), name).unwrap();
    }
    source.share(SkillSelection::Selected(["review".into(), "extra".into()].into())).await;
    source.sync("Mac mini").await;
    reader.sync("hub").await;
    let status = reader.configure(Configure::Status).await.peers.unwrap();
    assert!(status.machines.iter().any(|m| m.available.iter().any(|name| name == "review")));
    assert!(!copy.join("skills/review").exists());
    hub.share(SkillSelection::Selected(Default::default())).await;
    fs::write(origin.join("skills/review/SKILL.md"), "revised").unwrap();
    source.sync("Mac mini").await;
    drop(source);
    reader.share(SkillSelection::Selected(["review".into()].into())).await;
    reader.sync("hub").await;
    assert_eq!(fs::read_to_string(copy.join("skills/review/SKILL.md")).unwrap(), "revised");
    assert!(!copy.join("skills/extra").exists());
    assert!(!hub_root.join("skills/review").exists());
    reader.share(SkillSelection::All).await;
    reader.sync("hub").await;
    assert_eq!(fs::read_to_string(copy.join("skills/extra/SKILL.md")).unwrap(), "extra");
    assert!(!copy.join("skills/private").exists());
}

#[tokio::test]
async fn a_machine_without_a_library_can_manage_sharing_between_other_members() {
    let (hub, receiver, address) = paired().await;
    let manager = Daemon::without_library();
    assert_eq!(manager.pair("hub", address, &hub.allow("manager").await).await, MachinesAnswer::Done);
    let library = hub.create_library().await;
    let source = hub.configure(Configure::Inspect).await.report.unwrap().member.unwrap();
    let other = receiver.configure(Configure::Inspect).await.report.unwrap().member.unwrap();
    let desired = SkillDistribution { source: Some(source.clone()), enabled: [source, other].into() };
    manager.distribute(desired.clone()).await;
    fs::write(library.join("AGENTS.md"), "shared").unwrap();
    receiver.sync("Mac mini").await;
    assert_eq!(manager.configure(Configure::Status).await.report.unwrap().distribution, Some(desired));
    assert_eq!(fs::read_to_string(receiver.store.home().path().join("AGENTS.md")).unwrap(), "shared");
    assert!(!manager.store.home().path().join("AGENTS.md").exists());
}

#[tokio::test]
async fn a_machine_without_a_library_completes_an_exchange_as_one_with_it_turned_off() {
    let (_hub, member, _) = paired_to(Daemon::without_library()).await;
    member.create_library().await;
    member.share(SkillSelection::All).await;
    member.sync("Mac mini").await;
    assert_eq!(member.configure(Configure::Status).await.peers.unwrap().machines[0].status, "Off");
}

#[tokio::test]
async fn moving_the_hub_preserves_shared_files_even_when_neither_hub_uses_them() {
    use lithium_protocol::machines::HubAction;

    let (hub, source, address) = paired_to(Daemon::without_library()).await;
    let next = Daemon::serving();
    next.ask(MachinesRequest::SetAccess { machine: None, access: MachineAccess::Full(WorkSwitches::BOTH) }).await;
    assert_eq!(next.pair("hub", address, &hub.allow("next").await).await, MachinesAnswer::Done);
    next.sync("hub").await;
    let root = source.create_library().await;
    let skill = root.join("skills/review");
    fs::create_dir(&skill).unwrap();
    fs::write(skill.join("SKILL.md"), "review").unwrap();
    fs::write(root.join("AGENTS.md"), "shared").unwrap();
    source.share(SkillSelection::All).await;
    source.sync("Mac mini").await;
    drop(source);
    let action = HubAction::Move { name: "next".into() };
    let answer = hub.ask(MachinesRequest::Hub { action }).await;
    assert!(matches!(answer, MachinesAnswer::Hub { .. }), "{answer:?}");
    drop(hub);

    let reader = Daemon::new();
    let address = super::lock(&next.machines.listening)[0];
    assert_eq!(reader.pair("hub", address, &next.allow("reader").await).await, MachinesAnswer::Done);
    let copy = reader.create_library().await;
    reader.share(SkillSelection::All).await;
    reader.sync("hub").await;
    assert_eq!(fs::read_to_string(copy.join("skills/review/SKILL.md")).unwrap(), "review");
    assert_eq!(fs::read_to_string(copy.join("AGENTS.md")).unwrap(), "shared");
    assert!(next.configure(Configure::Status).await.source.is_none());
}

#[tokio::test]
async fn a_machine_without_a_library_refuses_to_start_one_here_or_for_another_member() {
    let (hub, member, _) = paired_to(Daemon::without_library()).await;
    let folder = hub.directory.beside("library");
    let create = || Configure::CreateAt(folder.display().to_string());
    for (asking, machine) in [(&hub, None), (&member, Some("Mac mini".into()))] {
        let answer = asking.ask(MachinesRequest::Configure { machine, action: create() }).await;
        assert!(matches!(answer, MachinesAnswer::Refused { .. }), "{answer:?}");
    }
    assert!(!folder.exists());
}

#[tokio::test]
async fn a_read_only_hub_forwards_accepted_versions_only_within_the_returning_members_selection() {
    let (relay, editor, address) = paired().await;
    let relay_root = relay.create_library().await;
    let origin = editor.create_library().await;
    for name in ["private", "review"] {
        let skill = origin.join("skills").join(name);
        fs::create_dir(&skill).unwrap();
        fs::write(skill.join("SKILL.md"), name).unwrap();
    }
    editor.share(SkillSelection::All).await;
    relay.share_as(SkillSelection::All, true).await;
    editor.sync("Mac mini").await;
    drop(editor);
    fs::write(relay_root.join("skills/review/SKILL.md"), "relay edit").unwrap();
    let joining = Daemon::new();
    assert_eq!(joining.pair("relay", address, &relay.allow("laptop").await).await, MachinesAnswer::Done);
    let copy = joining.create_library().await;
    joining.share(SkillSelection::Selected(["review".into()].into())).await;
    joining.sync("relay").await;
    assert_eq!(fs::read_to_string(copy.join("skills/review/SKILL.md")).unwrap(), "review");
    assert!(!copy.join("skills/private").exists());
}

#[tokio::test]
async fn agreement_between_peers_does_not_replace_a_later_edit_made_during_the_conflict() {
    let (relay, first, address) = paired().await;
    let other = Daemon::new();
    assert_eq!(other.pair("relay", address, &relay.allow("other").await).await, MachinesAnswer::Done);
    relay.create_library().await;
    let left = first.create_library().await.join("AGENTS.md");
    let right = other.create_library().await.join("AGENTS.md");
    fs::write(&left, "base").unwrap();
    for node in [&relay, &first, &other] {
        node.share(SkillSelection::All).await;
    }
    first.sync("Mac mini").await;
    other.sync("relay").await;
    fs::write(&right, "other").unwrap();
    other.sync("relay").await;
    fs::write(&left, "same").unwrap();
    first.sync("Mac mini").await;
    fs::write(&left, "work in progress").unwrap();
    fs::write(&right, "same").unwrap();
    other.sync("relay").await;
    first.sync("Mac mini").await;
    assert_eq!(fs::read_to_string(left).unwrap(), "work in progress");
}

#[tokio::test]
async fn an_interrupted_transfer_cannot_install_just_one_of_the_competing_versions() {
    let (relay, first, address) = paired().await;
    let other = Daemon::new();
    let late = Daemon::new();
    assert_eq!(other.pair("relay", address, &relay.allow("other").await).await, MachinesAnswer::Done);
    assert_eq!(late.pair("relay", address, &relay.allow("late").await).await, MachinesAnswer::Done);
    relay.create_library().await;
    let left = first.create_library().await.join("AGENTS.md");
    let right = other.create_library().await.join("AGENTS.md");
    let live = late.create_library().await.join("AGENTS.md");
    fs::write(&left, "base").unwrap();
    for node in [&relay, &first, &other, &late] {
        node.share(SkillSelection::All).await;
    }
    first.sync("Mac mini").await;
    other.sync("relay").await;
    late.sync("relay").await;
    assert_eq!(fs::read_to_string(&live).unwrap(), "base");
    fs::write(&right, "right").unwrap();
    other.sync("relay").await;
    fs::write(&left, "left").unwrap();
    first.sync("Mac mini").await;
    let relay_key = relay.machines.key().unwrap().public();
    let late_key = late.machines.key().unwrap().public();
    let opened = std::time::Instant::now();
    let start = late.machines.library_packet(relay_key, opened, None).await.unwrap();
    let offer = relay.machines.library_packet(late_key, opened, Some(start)).await.unwrap();
    let wanted = late.machines.library_packet(relay_key, opened, Some(offer)).await.unwrap();
    let sent = relay.machines.library_packet(late_key, opened, Some(wanted)).await.unwrap();
    // A batch can fit one package while the next waits for another message.
    // Deliver only that first batch, then check the live file after reopening.
    let mut packet = serde_json::to_value(sent).unwrap();
    let changes = packet["changes"].as_array_mut().unwrap();
    assert_eq!(changes.len(), 2);
    changes.truncate(1);
    late.machines.library_packet(relay_key, opened, Some(serde_json::from_value(packet).unwrap())).await.unwrap();
    assert_eq!(fs::read_to_string(&live).unwrap(), "base");
    let reopened =
        std::sync::Arc::new(super::Machines::new(&late.store, super::ListSender::new(8), crate::linear::ENDPOINT));
    super::said_of(&reopened, MachinesRequest::Configure { machine: None, action: Configure::Status }).await;
    assert_eq!(fs::read_to_string(&live).unwrap(), "base");
    late.sync("relay").await;
    assert_eq!(fs::read_to_string(&live).unwrap(), "base");
    assert!(!late.configure(Configure::Status).await.peers.unwrap().issues.is_empty());
}

#[tokio::test]
async fn moving_files_out_of_the_library_while_offline_keeps_their_drafts_private() {
    let (desk, laptop, _) = paired().await;
    let left = desk.create_library().await;
    let right = laptop.create_library().await;
    let skill = "skills/review";
    let guide = "docs/draft.md";
    fs::create_dir(left.join(skill)).unwrap();
    fs::write(left.join(skill).join("SKILL.md"), "shared").unwrap();
    desk.share(SkillSelection::All).await;
    laptop.share(SkillSelection::All).await;
    laptop.sync("Mac mini").await;
    fs::write(left.join(skill).join("SKILL.md"), "offline edit").unwrap();
    fs::write(left.join(guide), "private").unwrap();
    desk.configure(Configure::Status).await;
    fs::rename(left.join(skill), left.join("aside")).unwrap();
    fs::rename(left.join(guide), left.join("private.md")).unwrap();
    laptop.sync("Mac mini").await;
    assert_eq!(fs::read_to_string(right.join(skill).join("SKILL.md")).unwrap(), "shared");
    assert!(!right.join(guide).exists());
}

#[tokio::test]
async fn an_external_link_cannot_withdraw_a_working_script_from_another_machine() {
    let (left, right, _) = paired().await;
    let sender = left.create_library().await;
    let receiver = right.create_library().await;
    let folder = sender.join("skills/review");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("SKILL.md"), "title").unwrap();
    fs::write(folder.join("run"), "executable").unwrap();
    left.share(SkillSelection::All).await;
    right.share(SkillSelection::All).await;
    right.sync("Mac mini").await;
    fs::write(folder.join("run"), "offline edit").unwrap();
    left.configure(Configure::Status).await;
    fs::write(sender.join("private"), "private").unwrap();
    let replacement = if folder.join("RUN").exists() { "RUN" } else { "run" };
    fs::remove_file(folder.join("run")).unwrap();
    std::os::unix::fs::symlink(sender.join("private"), folder.join(replacement)).unwrap();
    right.sync("Mac mini").await;
    assert_eq!(fs::read_to_string(receiver.join("skills/review/run")).unwrap(), "executable");
    assert!(!left.configure(Configure::Status).await.peers.unwrap().issues.is_empty());
}

#[tokio::test]
async fn a_case_only_move_keeps_the_previous_copy_and_never_hides_the_new_one() {
    let (left, right, _) = paired().await;
    let sender = left.create_library().await;
    let receiver = right.create_library().await;
    let old = sender.join("skills/Review");
    let new = sender.join("skills/review");
    fs::create_dir(&old).unwrap();
    fs::write(old.join("SKILL.md"), "first").unwrap();
    left.share(SkillSelection::All).await;
    right.share(SkillSelection::All).await;
    right.sync("Mac mini").await;
    let insensitive = new.exists();
    fs::rename(&old, &new).unwrap();
    fs::write(new.join("SKILL.md"), "second").unwrap();
    fs::write(sender.join("docs/guide.md"), "unrelated").unwrap();
    right.sync("Mac mini").await;
    assert_eq!(fs::read_to_string(receiver.join("docs/guide.md")).unwrap(), "unrelated");
    assert_eq!(fs::read_to_string(receiver.join("skills/Review/SKILL.md")).unwrap(), "first");
    assert_eq!(fs::read_to_string(new.join("SKILL.md")).unwrap(), "second");
    if insensitive {
        for machine in [&left, &right] {
            let status = machine.configure(Configure::Status).await.peers.unwrap();
            assert_eq!(status.status, "Conflict");
            assert!(status.issues.iter().any(|s| s.contains("skills/Review") && s.contains("skills/review")));
        }
    } else {
        assert!(!old.exists());
        assert_eq!(fs::read_to_string(receiver.join("skills/review/SKILL.md")).unwrap(), "second");
    }
}

#[tokio::test]
async fn a_replacement_library_inherits_neither_permission_to_share_nor_history() {
    let (desk, laptop, _) = paired().await;
    let original = desk.create_library().await.join("AGENTS.md");
    let root = laptop.create_library().await;
    fs::write(&original, "shared").unwrap();
    desk.share(SkillSelection::All).await;
    laptop.share(SkillSelection::All).await;
    laptop.sync("Mac mini").await;
    fs::rename(&root, root.with_file_name("moved")).unwrap();
    fs::create_dir(&root).unwrap();
    let independent = root.join("AGENTS.md");
    fs::write(&independent, "independent").unwrap();
    fs::create_dir(root.join("docs")).unwrap();
    fs::write(root.join("docs/unrelated.md"), "private").unwrap();
    laptop.sync("Mac mini").await;
    assert!(!original.with_file_name("docs").join("unrelated.md").exists());
    laptop.configure(Configure::Disconnect).await;
    laptop.configure(Configure::Use(root.display().to_string())).await;
    laptop.share(SkillSelection::All).await;
    laptop.sync("Mac mini").await;
    assert_eq!(fs::read_to_string(original).unwrap(), "shared");
    assert_eq!(fs::read_to_string(independent).unwrap(), "independent");
}

#[tokio::test]
async fn resuming_publication_shares_the_current_work_instead_of_reviving_superseded_drafts() {
    let (first, second, _) = paired().await;
    let left = first.create_library().await.join("skills");
    let right = second.create_library().await.join("skills");
    let same = "review/SKILL.md";
    let revised = "check/SKILL.md";
    for file in [same, revised] {
        fs::create_dir(left.join(file).parent().unwrap()).unwrap();
        fs::write(left.join(file), "base").unwrap();
    }
    first.share(SkillSelection::All).await;
    second.share(SkillSelection::All).await;
    second.sync("Mac mini").await;
    for file in [same, revised] {
        fs::write(left.join(file), "offline").unwrap();
    }
    first.configure(Configure::Status).await;
    first.share_as(SkillSelection::All, true).await;
    fs::write(left.join(revised), "latest").unwrap();
    fs::write(right.join(same), "offline").unwrap();
    fs::write(right.join(revised), "different").unwrap();
    second.sync("Mac mini").await;
    fs::write(right.join(same), "new").unwrap();
    second.sync("Mac mini").await;
    assert_eq!(fs::read_to_string(left.join(same)).unwrap(), "new");
    assert_eq!(fs::read_to_string(left.join(revised)).unwrap(), "latest");
    assert_eq!(fs::read_to_string(right.join(revised)).unwrap(), "different");

    first.share(SkillSelection::All).await;
    // Both machines independently reached the same content before reconnecting.
    fs::write(right.join(revised), "latest").unwrap();
    second.sync("Mac mini").await;
    for machine in [&first, &second] {
        let peers = machine.configure(Configure::Status).await.peers.unwrap();
        assert!(peers.issues.is_empty(), "{:?}", peers.issues);
    }
    fs::write(left.join(revised), "following edit").unwrap();
    second.sync("Mac mini").await;
    assert_eq!(fs::read_to_string(right.join(revised)).unwrap(), "following edit");
}

#[tokio::test]
async fn a_folder_without_a_manifest_stays_in_place_and_blocks_the_incoming_skill() {
    let (first, second, _) = paired().await;
    let source = first.create_library().await.join("skills/review");
    let destination = second.create_library().await.join("skills/review");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&destination).unwrap();
    fs::write(source.join("SKILL.md"), "incoming").unwrap();
    fs::write(destination.join("notes"), "unrelated").unwrap();
    first.share(SkillSelection::All).await;
    second.share(SkillSelection::All).await;
    second.sync("Mac mini").await;
    let status = second.configure(Configure::Status).await.peers.unwrap();
    assert!(status.issues.iter().any(|issue| issue.contains("skills/review")));
    assert_eq!(fs::read_to_string(destination.join("notes")).unwrap(), "unrelated");
    assert!(!destination.join("SKILL.md").exists());
}

#[tokio::test]
async fn an_existing_empty_global_file_is_not_a_placeholder_for_an_incoming_document() {
    let (first, second, _) = paired().await;
    let sender = first.create_library().await;
    fs::write(sender.join("AGENTS.md"), "incoming").unwrap();
    let home = &second.directory.0;
    fs::write(home.join("CLAUDE.md"), "").unwrap();
    second.configure(Configure::CreateAt(home.display().to_string())).await;
    first.share(SkillSelection::All).await;
    second.share(SkillSelection::All).await;
    second.sync("Mac mini").await;
    assert_eq!(fs::read_to_string(home.join("CLAUDE.md")).unwrap(), "");
    assert!(!home.join("AGENTS.md").exists());
    assert_eq!(fs::read_to_string(sender.join("AGENTS.md")).unwrap(), "incoming");
    assert_eq!(second.configure(Configure::Status).await.peers.unwrap().status, "Conflict");
}

async fn library_item(machine: &Daemon, name: &str) -> lithium_protocol::configuration::LibraryItem {
    let status = machine.configure(Configure::Status).await;
    status.peers.unwrap().items.into_iter().find(|item| item.name == name).expect("reviewable library item")
}

#[tokio::test]
async fn an_unchanged_peer_applies_only_confirmed_removals_and_can_recover_the_whole_skill() {
    let (desk, laptop, _) = paired().await;
    let name = "skills/review";
    let left = desk.create_library().await.join(name);
    let right = laptop.create_library().await.join(name);
    fs::create_dir(&left).unwrap();
    fs::write(left.join("SKILL.md"), "instructions").unwrap();
    fs::write(left.join("run"), "script").unwrap();
    desk.share(SkillSelection::All).await;
    laptop.share(SkillSelection::All).await;
    laptop.sync("Mac mini").await;
    fs::remove_dir_all(&left).unwrap();
    laptop.sync("Mac mini").await;
    assert_eq!(fs::read_to_string(right.join("run")).unwrap(), "script");
    let missing = library_item(&desk, name).await;
    desk.configure(Configure::Delete(missing.key)).await;
    laptop.sync("Mac mini").await;
    assert!(!left.exists() && !right.exists());
    let deleted = library_item(&laptop, name).await;
    laptop.configure(Configure::Restore { key: deleted.key, backup: Some(0) }).await;
    laptop.sync("Mac mini").await;
    assert_eq!(fs::read_to_string(left.join("SKILL.md")).unwrap(), "instructions");
    assert_eq!(fs::read_to_string(left.join("run")).unwrap(), "script");
}

#[tokio::test]
async fn starting_again_keeps_deleted_skills_recoverable_only_by_a_fresh_choice() {
    let (hub, member, _) = paired().await;
    let source = hub.machines.key().unwrap().public().member_id();
    let enabled = [source.clone(), member.machines.key().unwrap().public().member_id()].into();
    let plan = SkillDistribution { source: Some(source), enabled };
    let name = "skills/review";
    let file = hub.create_library().await.join(name).join("SKILL.md");
    fs::create_dir(file.parent().unwrap()).unwrap();
    fs::write(&file, "recoverable").unwrap();
    hub.distribute(plan.clone()).await;
    let item = library_item(&hub, name).await;
    hub.configure(Configure::Delete(item.key)).await;
    let restore =
        |item: lithium_protocol::configuration::LibraryItem| Configure::Restore { key: item.key, backup: Some(0) };
    let old = restore(library_item(&hub, name).await);
    hub.distribute(Default::default()).await;
    hub.distribute(plan).await;
    let _ = hub.ask(MachinesRequest::Configure { machine: None, action: old }).await;
    member.sync("Mac mini").await;
    let copy = member.store.home().path().join(name).join("SKILL.md");
    assert!(!file.exists() && !copy.exists());
    hub.configure(restore(library_item(&hub, name).await)).await;
    member.sync("Mac mini").await;
    assert_eq!(fs::read_to_string(copy).unwrap(), "recoverable");
}

#[tokio::test]
async fn a_concurrent_edit_survives_group_deletion_and_is_available_for_resolution() {
    let (desk, laptop, _) = paired().await;
    let name = "docs/guide.md";
    let left = desk.create_library().await.join(name);
    let right = laptop.create_library().await.join(name);
    fs::write(&left, "base").unwrap();
    desk.share(SkillSelection::All).await;
    laptop.share(SkillSelection::All).await;
    laptop.sync("Mac mini").await;
    fs::remove_file(&left).unwrap();
    fs::write(&right, "independent").unwrap();
    // The edit arrives before the deletion is confirmed but was never installed.
    laptop.sync("Mac mini").await;
    let item = library_item(&desk, name).await;
    desk.configure(Configure::Delete(item.key)).await;
    laptop.sync("Mac mini").await;
    assert!(!left.exists());
    assert_eq!(fs::read_to_string(&right).unwrap(), "independent");
    let review = desk.configure(resolve(Resolve::Review(name.into()))).await.conflict.unwrap();
    assert_eq!(review.deletions.len(), 1);
    assert!(review.files.iter().any(|f| f.values.iter().any(|v| v.contains("independent"))));
}

#[tokio::test]
async fn a_machine_with_limited_access_catches_up_on_new_skills_until_the_group_switch_is_off() {
    let (hub, worker, _) = paired().await;
    let serving = tokio::spawn(worker.machines.keep_listening(
        vec![super::ListenAddress::At("127.0.0.1:0".parse().unwrap())],
        tokio::sync::mpsc::unbounded_channel().0,
    ));
    worker.ask(MachinesRequest::SetAccess { machine: None, access: MachineAccess::Limited }).await;
    let library = hub.create_library().await;
    let source = hub.machines.key().unwrap().public().member_id();
    let enabled = [source.clone(), worker.machines.key().unwrap().public().member_id()].into();
    let both = SkillDistribution { source: Some(source.clone()), enabled };
    let alone = SkillDistribution { source: Some(source.clone()), enabled: [source].into() };
    hub.distribute(both).await;
    worker.sync("Mac mini").await;

    let package = library.join("skills/review");
    fs::create_dir_all(&package).unwrap();
    let file = package.join("SKILL.md");
    fs::write(&file, "First version").unwrap();
    worker.sync("Mac mini").await;
    let copy = worker.store.home().path().join("skills/review/SKILL.md");
    assert_eq!(fs::read_to_string(&copy).unwrap(), "First version");

    hub.distribute(alone).await;
    fs::write(&file, "Next version").unwrap();
    worker.sync("Mac mini").await;
    assert_eq!(fs::read_to_string(copy).unwrap(), "First version");
    serving.abort();
}

#[tokio::test]
async fn an_old_peer_approval_cannot_share_with_a_member_left_out_of_the_group_library() {
    let (hub, member, _) = paired().await;
    let root = hub.create_library().await;
    let other = member.create_library().await;
    member.share(SkillSelection::All).await;
    let id = hub.machines.key().unwrap().public().member_id();
    let desired = SkillDistribution { source: Some(id.clone()), enabled: [id].into() };
    hub.distribute(desired).await;
    fs::write(root.join("AGENTS.md"), "Private").unwrap();
    member.sync("Mac mini").await;
    assert_eq!(fs::read_to_string(other.join("AGENTS.md")).unwrap(), "");
}

#[tokio::test]
async fn enabling_a_personal_library_does_not_publish_its_private_skills_to_the_group() {
    let (hub, member, _) = paired().await;
    let shared = hub.create_library().await;
    let local = member.create_library().await;
    let private = local.join("skills/private");
    fs::create_dir_all(&private).unwrap();
    fs::write(private.join("SKILL.md"), "local only").unwrap();
    let source = hub.machines.key().unwrap().public().member_id();
    let enabled = [source.clone(), member.machines.key().unwrap().public().member_id()].into();
    let desired = SkillDistribution { source: Some(source), enabled };
    hub.distribute(desired).await;
    member.sync("Mac mini").await;
    assert!(!shared.join("skills/private").exists());
    assert_eq!(fs::read_to_string(private.join("SKILL.md")).unwrap(), "local only");
}

#[tokio::test]
async fn hub_can_enable_a_shared_skill_while_the_source_is_offline() {
    let (hub, source, _) = paired().await;
    let root = hub.create_library().await;
    let skill = source.create_library().await.join("skills/check");
    fs::create_dir(&skill).unwrap();
    fs::write(skill.join("SKILL.md"), "shared").unwrap();
    source.share(SkillSelection::All).await;
    source.sync("Mac mini").await;
    drop(source);
    assert!(!root.join("skills/check").exists());
    let restarted =
        std::sync::Arc::new(super::Machines::new(&hub.store, super::ListSender::new(8), crate::linear::ENDPOINT));
    let status = restarted.configure(Configure::Status).await.unwrap();
    assert_eq!(status.peers.unwrap().shared_skills, ["check"]);
    let source = status.source.unwrap();
    restarted
        .configure(Configure::Peers {
            folder: source.path,
            instructions: source.instructions,
            plan: Some(PeerPlan { skills: SkillSelection::Selected(["check".into()].into()), receive_only: false }),
        })
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(root.join("skills/check/SKILL.md")).unwrap(), "shared");
}

#[tokio::test]
async fn a_new_library_does_not_redistribute_the_previous_sources_files() {
    let (hub, receiver, address) = paired().await;
    let other = Daemon::new();
    assert_eq!(other.pair("hub", address, &hub.allow("other").await).await, MachinesAnswer::Done);
    let id = |daemon: &Daemon| daemon.machines.key().unwrap().public().member_id();
    let old = SkillDistribution { source: Some(id(&hub)), enabled: [id(&hub), id(&receiver)].into() };
    let new = SkillDistribution { source: Some(id(&hub)), enabled: [id(&hub), id(&receiver), id(&other)].into() };
    let file = hub.create_library().await.join("skills/retired/SKILL.md");
    fs::create_dir(file.parent().unwrap()).unwrap();
    fs::write(&file, "private after withdrawal").unwrap();
    hub.distribute(old.clone()).await;
    receiver.sync("Mac mini").await;
    let kept = receiver.store.home().path().join("skills/retired/SKILL.md");
    assert!(kept.exists());
    hub.distribute(Default::default()).await;
    let replacement = hub.directory.beside("replacement");
    hub.configure(Configure::CreateAt(replacement.display().to_string())).await;
    fs::create_dir(replacement.join("skills/new")).unwrap();
    fs::write(replacement.join("skills/new/SKILL.md"), "fresh").unwrap();
    // The returning member missed both changes and sees the same source and recipients.
    hub.distribute(old).await;
    receiver.sync("Mac mini").await;
    assert_eq!(fs::read_to_string(kept).unwrap(), "private after withdrawal");
    assert_eq!(fs::read_to_string(receiver.store.home().path().join("skills/new/SKILL.md")).unwrap(), "fresh");

    hub.distribute(new).await;
    other.sync("hub").await;
    assert_eq!(fs::read_to_string(other.store.home().path().join("skills/new/SKILL.md")).unwrap(), "fresh");
    assert!(!other.store.home().path().join("skills/retired").exists());
    assert!(!replacement.join("skills/retired").exists());
}
