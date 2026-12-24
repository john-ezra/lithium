use crate::client::{Client, SocketPath, code_from, start_daemon_listening_with, until};
use crate::repository::{git, repository, text};
use lithium_protocol::environment::EnvironmentAction;
use lithium_protocol::machines::{MachinesAnswer, MachinesRequest};
use lithium_protocol::request;
use lithiumd::{Agents, Git};

/// The files come from another machine and the command needs them, so a project that arrived without either, or in the
/// other order, would look added and not work. Windows keeps no private project files yet.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_added_to_a_machine_gets_its_private_files_and_then_its_setup_after_the_client_that_asked_has_gone() {
    let (home, far) = (SocketPath::new(), SocketPath::new());
    let source = repository(&home, "source");
    let remote = "https://example.test/org/project.git";
    std::fs::write(source.join(".gitignore"), ".env\n").unwrap();
    git(&source, &["add", ".gitignore"]);
    git(&source, &["commit", "--quiet", "-m", "Ignore the environment"]);
    git(&source, &["remote", "add", "origin", remote]);
    std::fs::write(source.join(".env"), "KEY=value\n").unwrap();
    let settings = far.folder().join("gitconfig");
    let rewritten = lithium_testing::slashed(text(&source));
    std::fs::write(&settings, format!("[url \"{rewritten}\"]\n insteadOf = {remote}\n")).unwrap();
    for (path, git) in [(&home, crate::client::isolated_git()), (&far, Git::with_settings(settings))] {
        start_daemon_listening_with(path, Agents::new(), "127.0.0.1:0".parse().unwrap(), git);
    }
    let (code, address) = code_from(&far, "Framework").await;
    let pair = MachinesRequest::Pair { name: "Mac mini".to_owned(), address, alternates: vec![], code };
    assert_eq!(Client::ask_machines(&home.0, &pair).await, MachinesAnswer::Done);
    let mut here = Client::join(&home.0).await;
    let project = here.call(request::AddProject { folder: text(&source).to_owned() }).await.unwrap();
    let inspect = MachinesRequest::Environment { machine: None, project, action: Box::new(EnvironmentAction::Inspect) };
    let MachinesAnswer::Environment { status } = Client::ask_machines(&home.0, &inspect).await else {
        panic!("the project's environment was not given")
    };
    let given = status.source.expect("the project has a remote");
    let folder = far.folder().join("clone");

    let mut there = Client::join(&far.0).await;
    let asked = request::AddCheckout {
        remote: given.remote,
        within: given.within,
        folder: text(&folder).to_owned(),
        from: status.here,
        files: Some([".env".to_owned()].into()),
        setup: Some("cp .env set-up".to_owned()),
    };
    there.subscribe(asked).await.unwrap();
    drop(there);

    let set_up = until("the setup command ran", async || std::fs::read_to_string(folder.join("set-up")).ok()).await;
    assert_eq!(set_up, "KEY=value\n");
}
