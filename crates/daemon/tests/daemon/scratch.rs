use crate::client::{Client, SocketPath, start_daemon};
use lithium_protocol::{SendId, Thread, request};
use lithiumd::{Agents, TestAgent};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

async fn start_alone(client: &mut Client, scratch: &str, first: &str) -> Thread {
    let start = request::Start {
        agent: None,
        selection: None,
        folder: scratch.to_owned(),
        worktree: None,
        first: Some(first.to_owned()),
        send_id: SendId::new().unwrap(),
    };
    let mut thread = client.opened(start).await.expect("the thread did not start");
    client.exchange(&mut thread, first).await;
    thread
}

#[tokio::test(flavor = "multi_thread")]
async fn each_thread_without_a_project_works_in_a_new_folder_of_its_own() {
    let path = SocketPath::new();
    let started_in: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
    let noting = started_in.clone();
    let agents = Agents::new().register("test", move |folder: &Path, _| {
        noting.lock().unwrap().push(folder.to_owned());
        Box::new(TestAgent::new(Duration::ZERO))
    });
    start_daemon(&path, agents);
    let mut client = Client::join(&path.0).await;

    let Ok(project) = client.call(request::NoProject {}).await else {
        panic!("the daemon offered no project for threads without one")
    };
    let scratch = Client::project(&path.0, project).await.folder;
    let before: Vec<_> = std::fs::read_dir(&scratch).unwrap().collect();
    let one = start_alone(&mut client, &scratch, "Does this start in a folder of its own?").await;
    let other = start_alone(&mut client, &scratch, "Does this start in a folder of its own?").await;

    assert!(before.is_empty(), "a new thread yet to be sent a message made {before:?}");
    assert_eq!(lithium_protocol::canonical(path.home().join("scratch")).unwrap(), Path::new(&scratch));
    for thread in [&one, &other] {
        let folder = Path::new(&thread.folder);
        assert_eq!((folder.parent(), folder.is_dir(), thread.project), (Some(Path::new(&scratch)), true, project));
    }
    assert_ne!(one.folder, other.folder);
    assert_eq!(*started_in.lock().unwrap(), [PathBuf::from(&one.folder), PathBuf::from(&other.folder)]);
}
