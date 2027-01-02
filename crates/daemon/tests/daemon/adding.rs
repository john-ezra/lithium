use crate::client::{Client, SocketPath, code_from, start_daemon_listening_with, until};
use crate::repository::{folder_beside, git, repository, text};
use lithium_protocol::environment::EnvironmentAction;
use lithium_protocol::machines::{MachineAccess, MachinesAnswer, MachinesRequest};
use lithium_protocol::request;
use lithiumd::{Agents, Git};

/// The files come from another machine and the command needs them, so a project that arrived without either, or in the
/// other order, would look added and not work. Windows keeps no private project files yet.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_added_to_a_machine_gets_its_private_files_and_then_its_setup_after_the_client_that_asked_has_gone() {
    for worker in [false, true] {
        add_checkout(worker, false).await;
        add_checkout(worker, true).await;
    }
}

async fn add_checkout(worker: bool, copy: bool) {
    let (home, far) = (SocketPath::new(), SocketPath::new());
    let (source, destination_git) = if copy {
        let folder = folder_beside(&home, "project");
        let nested = repository(&home, "project/core");
        std::fs::write(nested.join("README.md"), "uncommitted").unwrap();
        std::fs::write(folder.join("draft"), "local changes").unwrap();
        std::fs::write(folder.join(".env.local"), "kept here").unwrap();
        (folder, crate::client::isolated_git())
    } else {
        let source = repository(&home, "source");
        let remote = "https://example.test/org/project.git";
        std::fs::write(source.join(".gitignore"), ".env\n").unwrap();
        git(&source, &["add", ".gitignore"]);
        git(&source, &["commit", "--quiet", "-m", "Ignore the environment"]);
        git(&source, &["remote", "add", "origin", remote]);
        let settings = far.folder().join("gitconfig");
        let rewritten = lithium_testing::slashed(text(&source));
        std::fs::write(&settings, format!("[url \"{rewritten}\"]\n insteadOf = {remote}\n")).unwrap();
        (source, Git::with_settings(settings))
    };
    std::fs::write(source.join(".env"), "KEY=value\n").unwrap();
    for (path, git) in [(&home, crate::client::isolated_git()), (&far, destination_git)] {
        start_daemon_listening_with(path, Agents::new(), "127.0.0.1:0".parse().unwrap(), git);
    }
    let (code, address) = code_from(&home, "Mac mini").await;
    let pair = MachinesRequest::Pair { access: None, name: "Framework".to_owned(), address, alternates: vec![], code };
    assert_eq!(Client::ask_machines(&far.0, &pair).await, MachinesAnswer::Done);
    let destination = if worker || copy {
        until("learned the destination address", async || {
            let MachinesAnswer::Machines { members, .. } = Client::ask_machines(&home.0, &MachinesRequest::List).await
            else {
                return None;
            };
            members.iter().any(|member| member.can_be_dialed()).then_some(())
        })
        .await;
        if worker {
            let kind = MachinesRequest::SetAccess { machine: Some("Mac mini".into()), access: MachineAccess::Limited };
            assert!(matches!(
                Client::ask_machines(&home.0, &kind).await,
                MachinesAnswer::Access { access: MachineAccess::Limited, .. }
            ));
        }
        let inspect =
            MachinesRequest::Configure { machine: None, action: lithium_protocol::configuration::Configure::Inspect };
        let MachinesAnswer::Configuration { status } = Client::ask_machines(&far.0, &inspect).await else { panic!() };
        Some(status.report.unwrap().member.unwrap())
    } else {
        None
    };
    let mut here = Client::join(&home.0).await;
    let project = here.call(request::AddProject { folder: text(&source).to_owned() }).await.unwrap();
    let inspect = MachinesRequest::Environment { machine: None, project, action: Box::new(EnvironmentAction::Inspect) };
    let MachinesAnswer::Environment { status } = Client::ask_machines(&home.0, &inspect).await else {
        panic!("the project's environment was not given")
    };
    let given = status.source.expect("a project can be added with or without a remote");
    let folder = far.folder().join("clone");

    let mut initiator = if worker || copy { here } else { Client::join(&far.0).await };
    let asked = request::AddCheckout {
        copy_to: destination.clone().filter(|_| copy),
        identity: given.identity,
        register: false,
        assign_to: destination.filter(|_| !copy),
        remote: given.remote,
        within: given.within,
        folder: text(&folder).to_owned(),
        from: status.here,
        files: Some([".env".to_owned()].into()),
        setup: Some("cp .env set-up.part && mv set-up.part set-up".to_owned()),
    };
    initiator.subscribe(asked).await.unwrap();
    drop(initiator);

    let set_up = until("the setup command ran", async || std::fs::read_to_string(folder.join("set-up")).ok()).await;
    assert_eq!(set_up, "KEY=value\n");
    if copy {
        assert_eq!(std::fs::read_to_string(folder.join("draft")).unwrap(), "local changes");
        assert!(!folder.join(".env.local").exists());
        let head = |root: &std::path::Path| git(&root.join("core"), &["rev-parse", "HEAD"]);
        assert_eq!(head(&folder), head(&source));
        assert_eq!(std::fs::read_to_string(folder.join("core/README.md")).unwrap(), "uncommitted");
    }
}
