use crate::client::{Client, Run, SocketPath, until};
use lithium_protocol::{ItemKind, ProjectId, Selection, Thread, ThreadId, TodoState, WORKFLOW_AGENT, request};
use lithiumd::{Agent, Agents, Turn, TurnFuture, TurnStart};
use std::sync::{Arc, Mutex};

type Briefs = Arc<Mutex<Vec<String>>>;

/// Never answers the first brief that asks it to hold.
struct Holding(Briefs);

impl Agent for Holding {
    fn run_turn<'a>(&'a mut self, start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        let TurnStart::Message(brief) = start else { unreachable!("it is never woken") };
        let held = {
            let mut briefs = self.0.lock().unwrap();
            briefs.push(brief.to_owned());
            brief == "hold" && briefs.iter().filter(|given| *given == brief).count() == 1
        };
        Box::pin(async move {
            turn.taken_up();
            if held {
                std::future::pending::<()>().await;
            }
            turn.say(ItemKind::AssistantText, &format!("{brief}, answered"));
            Ok(())
        })
    }
}

const SCRIPT: &str = r#"
workflow("Holds", {steps = {"Agents", "Commands"}}, function(task)
  step("Agents")
  local first = agent{agent = "holding", brief = task}
  agent{agent = "holding", brief = "hold"}
  run("echo '" .. first.reply .. "' >> ran")
  step("Commands")
  run("echo held >> ran; if [ ! -e held ]; then touch held; sleep 300; fi")
  say(agent{thread = first.thread, brief = "last"}.reply)
end)
"#;

async fn thread(path: &SocketPath, id: ThreadId) -> Thread {
    Client::join(&path.0).await.open(id).await
}

#[test]
fn a_run_the_daemon_stops_in_goes_on_and_does_nothing_again_that_it_had_finished() {
    let (path, briefs) = (SocketPath::new(), Briefs::default());
    let agents = || {
        let given = briefs.clone();
        Agents::new().register("holding", move |_, _| Box::new(Holding(given.clone())))
    };
    let folder = path.folder().join("project");
    std::fs::create_dir_all(&folder).unwrap();
    let run = Run::start(&path, agents());
    let ProjectId(project) = run.block_on(async {
        let asked = request::AddProject { folder: folder.to_str().unwrap().to_owned() };
        Client::join(&path.0).await.call(asked).await.unwrap_or_else(|failure| panic!("{}", failure.message))
    });
    assert!(run.stop());
    let steps = ["Agents", "Commands"];
    let kept = serde_json::json!({"version": 1, "next": 2, "workflows": [
        {"id": 1, "project": project, "name": "Holds", "steps": steps, "script": SCRIPT},
    ]});
    std::fs::write(path.state().join("workflows.json"), kept.to_string()).unwrap();

    let run = Run::start(&path, agents());
    let id = run.block_on(async {
        let mut client = Client::join(&path.0).await;
        let id = client.start(WORKFLOW_AGENT, folder.to_str().unwrap()).await.id;
        let chosen = Selection { model: Some("1".to_owned()), ..Selection::default() };
        client.say_on(id, "first", Some(chosen)).await;
        until("the brief it holds", async || (briefs.lock().unwrap().len() == 2).then_some(())).await;
        id
    });
    run.kill();
    let run = Run::start(&path, agents());
    run.block_on(until("the command it holds", async || folder.join("held").exists().then_some(())));
    assert!(run.stop());
    let run = Run::start(&path, agents());
    let ended = run.block_on(until("the run's end", async || {
        Some(thread(&path, id).await).filter(|thread| thread.running_turn.is_none())
    }));
    assert!(run.stop());

    assert_eq!(*briefs.lock().unwrap(), ["first", "hold", "hold", "last"]);
    assert_eq!(std::fs::read_to_string(folder.join("ran")).unwrap(), "first, answered\nheld\nheld\n");
    let said = ended.items.iter().rev().find(|item| item.kind == ItemKind::AssistantText).map(|item| &*item.text);
    assert_eq!(said, Some("last, answered"));
    assert!(ended.items.iter().all(|item| item.kind != ItemKind::Failure), "{:?}", ended.items);
    let todos: Vec<_> = ended.items.iter().flat_map(|item| &item.todos).map(|todo| todo.state).collect();
    assert_eq!(todos, [TodoState::Done; 2]);
}
