mod client;

use client::{Client, Run, SocketPath};
use lithium_protocol::{
    ClientMessage, DaemonMessage, ItemKind, NewSchedule, ProjectId, Schedule, ScheduleAct, ScheduledTask,
};
use lithiumd::{Agent, Agents, Turn, TurnFuture, TurnStart};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// When is in milliseconds since the Unix epoch.
type Prompts = Arc<Mutex<Vec<(String, u64)>>>;

struct Noting {
    given: Prompts,
}

impl Agent for Noting {
    fn run_turn<'a>(&'a mut self, start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        if let TurnStart::Message(text) = start {
            self.given.lock().unwrap().push((text.to_owned(), now()));
        }
        Box::pin(async move {
            let reply = turn.start_item(ItemKind::AssistantText, "Noted");
            turn.complete(reply);
            Ok(())
        })
    }
}

fn noting(given: &Prompts) -> Agents {
    let given = given.clone();
    Agents::new().register("noting", move |_, _| Box::new(Noting { given: given.clone() }))
}

fn now() -> u64 {
    u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis()).unwrap()
}

async fn project(client: &mut Client, path: &SocketPath) -> ProjectId {
    let folder = path.0.parent().unwrap().join("project");
    client.send(ClientMessage::AddProject { folder: folder.to_str().unwrap().to_owned() }).await;
    match client.message().await {
        Some(DaemonMessage::Project { project }) => project.id,
        other => panic!("the project was not added: {other:?}"),
    }
}

async fn add(client: &mut Client, project: ProjectId, prompt: &str, schedule: Schedule) -> Vec<ScheduledTask> {
    let task = NewSchedule { title: None, prompt: prompt.to_owned(), schedule, project, worktree: false, agent: None };
    let request = client.send(ClientMessage::Schedule { act: ScheduleAct::Add { task } }).await;
    let mut acted = false;
    loop {
        let line = client.said().await.expect("the daemon closed the connection");
        match line.message {
            DaemonMessage::ScheduleActed { refused } if line.request == Some(request) => {
                assert_eq!(refused, None);
                acted = true;
            }
            DaemonMessage::Schedules { tasks, .. } if acted || !tasks.is_empty() => return tasks,
            _ => {}
        }
    }
}

async fn schedules(client: &mut Client) -> Vec<ScheduledTask> {
    loop {
        match client.message().await {
            Some(DaemonMessage::Schedules { tasks, .. }) => return tasks,
            Some(_) => {}
            None => panic!("the daemon closed the connection"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_to_run_once_runs_at_its_time_and_is_spent() {
    let (path, given) = (SocketPath::new(), Prompts::default());
    client::start_daemon(&path, noting(&given));
    let mut client = Client::join(&path.0).await;
    let project = project(&mut client, &path).await;
    client.send(ClientMessage::Schedules).await;
    assert!(schedules(&mut client).await.is_empty());
    let run_at = now() + 1_500;

    let added = add(&mut client, project, "Look at the build.", Schedule::Once { run_at }).await;
    while !schedules(&mut client).await.is_empty() {}

    assert_eq!(added.len(), 1, "{added:?}");
    assert_eq!(added[0].next_run_at, Some(run_at));
    let given = given.lock().unwrap().clone();
    assert_eq!(given.len(), 1, "{given:?}");
    assert_eq!(given[0].0, "Look at the build.");
    assert!(given[0].1 >= run_at, "it ran {} ms before its time", run_at - given[0].1);
    client.send(ClientMessage::List).await;
    let Some(DaemonMessage::List { threads, .. }) = client.message().await else { panic!("no list") };
    assert_eq!(threads.iter().map(|thread| thread.project).collect::<Vec<_>>(), [project]);
}

#[test]
fn a_task_is_kept_across_a_restart() {
    let (path, given) = (SocketPath::new(), Prompts::default());
    let run = Run::start(&path, noting(&given));
    let added = run.block_on(async {
        let mut client = Client::join(&path.0).await;
        let project = project(&mut client, &path).await;
        client.send(ClientMessage::Schedules).await;
        schedules(&mut client).await;
        let schedule = Schedule::FixedTime { time_of_day: "09:30".to_owned(), weekdays: vec![1, 2, 3, 4, 5] };
        add(&mut client, project, "Read the overnight logs.", schedule).await
    });
    assert!(run.stop());

    let run = Run::start(&path, noting(&given));
    let kept = run.block_on(async {
        let mut client = Client::join(&path.0).await;
        client.send(ClientMessage::Schedules).await;
        tokio::time::timeout(Duration::from_secs(120), schedules(&mut client)).await.unwrap()
    });
    assert!(run.stop());

    assert_eq!(kept, added);
    assert!(kept[0].next_run_at.is_some_and(|next| next > now()), "{kept:?}");
}
