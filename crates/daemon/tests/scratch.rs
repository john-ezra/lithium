//! Threads without a project, over the daemon's real socket, as the interface starts them.

mod client;

use client::{Client, SocketPath, start_daemon};
use nullcode_protocol::{ClientMessage, DaemonMessage, Project, SendId, Thread};
use nullcoded::{Agents, TestAgent};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Starts a thread without a project on `client`, in the scratch folder `scratch`, whose first message is to be
/// `first`, and sends it that message.
async fn start_alone(client: &mut Client, scratch: &str, first: &str) -> Thread {
    let start = ClientMessage::Start {
        agent: None,
        folder: scratch.to_owned(),
        worktree: None,
        first: Some(first.to_owned()),
        send_id: SendId::new().unwrap(),
    };
    client.send(start).await;
    let Some(DaemonMessage::Opened { mut thread }) = client.message().await else { panic!("the thread did not start") };
    client.exchange(&mut thread, first).await;
    thread
}

/// A thread started without a project works in a new folder of its own inside the scratch folder, where its agent
/// is started, and a second such thread in another; asking for the project, as showing a new thread does, makes no
/// thread a folder.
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

    client.send(ClientMessage::NoProject).await;
    let Some(DaemonMessage::Project { project: Project { id: project, folder: scratch, .. } }) = client.message().await
    else {
        panic!("the daemon offered no project for threads without one")
    };
    let before: Vec<_> = std::fs::read_dir(&scratch).unwrap().collect();
    let one = start_alone(&mut client, &scratch, "Does this start in a folder of its own?").await;
    let other = start_alone(&mut client, &scratch, "Does this start in a folder of its own?").await;

    assert!(before.is_empty(), "a new thread yet to be sent a message made {before:?}");
    assert_eq!(std::fs::canonicalize(path.home().join("scratch")).unwrap(), Path::new(&scratch));
    for thread in [&one, &other] {
        let folder = Path::new(&thread.folder);
        assert_eq!((folder.parent(), folder.is_dir(), thread.project), (Some(Path::new(&scratch)), true, project));
    }
    assert_ne!(one.folder, other.folder);
    assert_eq!(*started_in.lock().unwrap(), [PathBuf::from(&one.folder), PathBuf::from(&other.folder)]);
}
