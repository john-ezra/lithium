use crate::client::{Client, Run, SocketPath, code_from, start_daemon_listening, until};
use crate::repository::{empty_repository, git};
use crate::tools::{self, Bridged, HOLD, WAIT};
use lithium_protocol::machines::{MachinesAnswer, MachinesRequest};
use lithium_protocol::{
    Item, ItemKind, ItemState, Model, ModelList, ProjectId, Reply, Selection, Setting, Settings, Thread, ThreadId,
    TodoState, WORKFLOW_AGENT, request,
};
use lithiumd::{Agent, Agents, Lister, Turn, TurnFailed, TurnFuture, TurnStart};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Briefs = Arc<Mutex<Vec<String>>>;

/// Never answers a brief that asks it to hold the first time it is given it, and fails one that asks it to fail then. It runs on another model than the one it
/// is asked for, which is said ahead of whatever its parent is told.
struct Holding(Briefs);

impl Agent for Holding {
    fn run_turn<'a>(&'a mut self, start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        let TurnStart::Message(brief) = start else { unreachable!("it is never woken") };
        let first = {
            let mut briefs = self.0.lock().unwrap();
            briefs.push(brief.to_owned());
            briefs.iter().filter(|given| *given == brief).count() == 1
        };
        Box::pin(async move {
            turn.taken_up();
            turn.settings(Settings { model: Setting::new("reported"), ..Settings::default() });
            if first && brief.starts_with("fail") {
                return Err(TurnFailed("It could not.".to_owned()));
            }
            if first && brief.starts_with("hold") {
                std::future::pending::<()>().await;
            }
            turn.say(ItemKind::AssistantText, &format!("{brief}, answered"));
            Ok(())
        })
    }
}

const ID: &str = "0123456789abcdef0123456789abcdef";

const SCRIPT: &str = r#"
workflow("Holds", {steps = {"Agents", "Commands"}}, function(task)
  step("Agents")
  local first = agent{agent = "holding", brief = task}
  agent{agent = "holding", model = "asked", brief = "hold"}
  run("echo '" .. first.reply .. "' >> ran")
  step("Commands")
  run("echo held >> ran; if [ ! -e held ]; then touch held; sleep 300; fi")
  say(agent{thread = first.thread, brief = "last"}.reply)
end)
"#;

const BRANCHES: &str = r#"
workflow("Holds", {steps = {"Agents"}, agents_at_once = 2}, function()
  local branches, ended = {}, {}
  for at, brief in ipairs{"hold one", "quick", "hold two", "late"} do
    branches[at] = function()
      local reply = agent{agent = "holding", brief = brief}.reply
      ended[#ended + 1] = brief
      if brief == "quick" then run("echo quick >> ran") end
      return reply
    end
  end
  local replies = parallel(branches)
  say(ended[1] .. " first: " .. table.concat(replies, "; "))
end)
"#;

const OTHER: &str = r#"
workflow("Other", {steps = {"Agents"}}, function(task)
  say("Checking...")
  if task == "find nothing" then return end
  if task == "check" then return run("test -e mended").ok and "clean" or "broken" end
  agent{agent = "holding", brief = "quick"}
  run("echo quick >> ran")
  return agent{agent = "holding", brief = "hold " .. task}.reply
end)
"#;

const STARTS_OTHER: &str = r#"
workflow("Holds", {steps = {"Agents"}}, function(task)
  run("echo before >> ran")
  local other = run_workflow{name = "Other", task = task}
  run("echo after >> ran")
  return "It gave: " .. tostring(other.result)
end)
"#;

const STARTS_ITSELF: &str = r#"
workflow("Holds", {steps = {"Agents"}}, function(task)
  agent{agent = "holding", brief = task}
  run_workflow{name = "Holds", task = task}
end)
"#;

const FAILS: &str = r#"
workflow("Holds", {steps = {"Agents", "Commands"}}, function(task)
  step("Agents")
  agent{agent = "holding", brief = task}
  parallel{
    function() agent{agent = "holding", brief = "beside"} end,
    function()
      agent{agent = "holding", brief = "under"}
      agent{agent = "holding", brief = "fail"}
    end,
  }
  step("Commands")
  agent{agent = "holding", brief = "hold"}
  say("It went through")
end)
"#;

async fn thread(path: &SocketPath, id: ThreadId) -> Thread {
    Client::join(&path.0).await.open(id).await
}

fn agents(briefs: &Briefs) -> Agents {
    let given = briefs.clone();
    let model = Model { id: "asked".to_owned(), name: "Asked".to_owned(), description: String::new(), project: None };
    let listed = ModelList::Listed {
        models: vec![model],
        options: Default::default(),
        default: None,
        resolved: Default::default(),
    };
    let lister: Lister = Arc::new(move || Box::pin(std::future::ready(listed.clone())));
    Agents::new().register_choosing("holding", move |_, _| Box::new(Holding(given.clone())), lister)
}

/// A daemon with the workflow, and [`OTHER`], in a project of its own, at the folder returned.
fn holds(path: &SocketPath, agents: impl Fn() -> Agents, steps: &[&str], script: &str) -> (Run, PathBuf) {
    let folder = path.folder().join("project");
    std::fs::create_dir_all(&folder).unwrap();
    let run = Run::start(path, agents());
    let ProjectId(project) = run.block_on(async {
        let asked = request::AddProject { folder: folder.to_str().unwrap().to_owned() };
        Client::join(&path.0).await.call(asked).await.unwrap_or_else(|failure| panic!("{}", failure.message))
    });
    assert!(run.stop());
    let kept = serde_json::json!({"version": 1, "workflows": [
        {"id": ID, "project": project, "name": "Holds", "steps": steps, "script": script},
        {"id": ID.replace('0', "f"), "project": project, "name": "Other", "steps": ["Agents"], "script": OTHER},
    ]});
    std::fs::write(path.state().join("workflows.json"), kept.to_string()).unwrap();
    (Run::start(path, agents()), folder)
}

/// Changes the script of the project's workflow `at`, while no daemon runs.
fn keep(path: &SocketPath, at: usize, script: &str) {
    let kept = path.state().join("workflows.json");
    let mut held: serde_json::Value = serde_json::from_slice(&std::fs::read(&kept).unwrap()).unwrap();
    held["workflows"][at]["script"] = script.into();
    std::fs::write(kept, held.to_string()).unwrap();
}

async fn begin(path: &SocketPath, folder: &Path, task: &str) -> ThreadId {
    let mut client = Client::join(&path.0).await;
    let id = client.start(WORKFLOW_AGENT, folder.to_str().unwrap()).await.id;
    let chosen = Selection { model: Some(ID.to_owned()), ..Selection::default() };
    let asked = client.say_on(id, task, Some(chosen)).await;
    // A client gone before it is answered may not have had its message taken.
    client.reply(asked).await;
    id
}

async fn ended(path: &SocketPath, id: ThreadId) -> Thread {
    until("the run's end", async || {
        Some(thread(path, id).await).filter(|thread| !thread.turns.is_empty() && thread.running_turn.is_none())
    })
    .await
}

/// Two that work at once begin in either order.
fn sorted(briefs: &Briefs) -> Vec<String> {
    let mut briefs = briefs.lock().unwrap().clone();
    briefs.sort();
    briefs
}

fn last_said(thread: &Thread) -> Option<&str> {
    thread.items.iter().rev().find(|item| item.kind == ItemKind::AssistantText).map(|item| &*item.text)
}

#[test]
fn a_run_the_daemon_stops_in_goes_on_and_does_nothing_again_that_it_had_finished() {
    let (path, briefs) = (SocketPath::new(), Briefs::default());
    let (run, folder) = holds(&path, || agents(&briefs), &["Agents", "Commands"], SCRIPT);
    let id = run.block_on(async {
        let id = begin(&path, &folder, "first").await;
        until("the brief it holds", async || (briefs.lock().unwrap().len() == 2).then_some(())).await;
        id
    });
    run.kill();
    let run = Run::start(&path, agents(&briefs));
    run.block_on(until("the command it holds", async || folder.join("held").exists().then_some(())));
    assert!(run.stop());
    let run = Run::start(&path, agents(&briefs));
    let ended = run.block_on(ended(&path, id));
    assert!(run.stop());

    assert_eq!(*briefs.lock().unwrap(), ["first", "hold", "hold", "last"]);
    assert_eq!(std::fs::read_to_string(folder.join("ran")).unwrap(), "first, answered\nheld\nheld\n");
    assert_eq!(last_said(&ended), Some("last, answered"));
    assert!(ended.items.iter().all(|item| item.kind != ItemKind::Failure), "{:?}", ended.items);
    let todos: Vec<_> = ended.items.iter().flat_map(|item| &item.todos).map(|todo| todo.state).collect();
    assert_eq!(todos, [TodoState::Done; 2]);
}

/// The daemon dies with one branch finished, two at work and the last waiting for a place.
#[test]
fn branches_go_on_after_a_restart_from_where_each_was_and_give_their_results_in_the_order_written() {
    let (path, briefs) = (SocketPath::new(), Briefs::default());
    let (run, folder) = holds(&path, || agents(&briefs), &["Agents"], BRANCHES);
    let id = run.block_on(async {
        let id = begin(&path, &folder, "go").await;
        until("both briefs it holds", async || (briefs.lock().unwrap().len() == 3).then_some(())).await;
        until("the quick branch's end", async || {
            let thread = thread(&path, id).await;
            let ran = |item: &Item| item.text.starts_with("Run ") && item.state == ItemState::Complete;
            thread.items.iter().any(ran).then_some(())
        })
        .await;
        id
    });
    run.kill();
    assert_eq!(sorted(&briefs), ["hold one", "hold two", "quick"]);
    let run = Run::start(&path, agents(&briefs));
    let ended = run.block_on(ended(&path, id));
    assert!(run.stop());

    assert_eq!(sorted(&briefs), ["hold one", "hold one", "hold two", "hold two", "late", "quick"]);
    assert_eq!(std::fs::read_to_string(folder.join("ran")).unwrap(), "quick\n");
    let said = "quick first: hold one, answered; quick, answered; hold two, answered; late, answered";
    assert_eq!(last_said(&ended), Some(said));
}

fn ran_through(script: &str) -> (Thread, Vec<String>) {
    let (path, briefs) = (SocketPath::new(), Briefs::default());
    let (run, folder) = holds(&path, || agents(&briefs), &["Agents"], script);
    let ended = run.block_on(async { ended(&path, begin(&path, &folder, "go").await).await });
    assert!(run.stop());
    (ended, sorted(&briefs))
}

#[test]
fn a_written_answer_counts_as_the_choice_it_matches_and_any_other_reaches_the_script_as_written() {
    let asks = r#"workflow("Holds", {steps = {"Agents"}}, function()
      local heard = {}
      local function asks(choices)
        local answer = ask{title = "Ship it?", choices = choices}
        heard[#heard + 1] = tostring(answer.choice) .. "/" .. answer.text
      end
      for _ = 1, 5 do asks{"Yes", "No"} end
      for _ = 1, 2 do asks{"Go", "GO!"} end
      say(table.concat(heard, "\n"))
    end)"#;
    let (path, briefs) = (SocketPath::new(), Briefs::default());
    let (run, folder) = holds(&path, || agents(&briefs), &["Agents"], asks);
    let ended = run.block_on(async {
        let id = begin(&path, &folder, "go").await;
        let mut client = Client::join(&path.0).await;
        for written in ["no", " NO ", "No.", "n", "no, make it bold", "GO!", "go"] {
            let item = until("the question", async || {
                let open = |item: &Item| item.kind == ItemKind::Question && item.state == ItemState::Open;
                thread(&path, id).await.items.into_iter().find(open).map(|item| item.id)
            })
            .await;
            let replies = vec![Reply::Wrote(written.to_owned())];
            client.call(request::Reply { thread: id, item, first: 0, replies }).await.unwrap();
        }
        ended(&path, id).await
    });
    assert!(run.stop());
    let heard = "No/No\nNo/No\nNo/No\nnil/n\nnil/no, make it bold\nGO!/GO!\nnil/go";
    assert_eq!(last_said(&ended), Some(heard));
}

#[test]
fn a_run_that_a_branch_stops_starts_no_agent_another_branch_has_just_asked_for() {
    let (ended, _) = ran_through(
        r#"workflow("Holds", {steps = {"Agents"}}, function()
          parallel{
            function() say("Nothing to do") stop("done") end,
            function() agent{agent = "holding", brief = "work"} end,
          }
        end)"#,
    );
    assert_eq!(last_said(&ended), Some("The workflow stopped: done"));
    assert_eq!(ended.tasks, []);
}

#[test]
fn branches_that_send_to_one_agent_are_each_given_the_reply_to_their_own_brief() {
    let (ended, briefs) = ran_through(
        r#"workflow("Holds", {steps = {"Agents"}}, function()
          local one = agent{agent = "holding", brief = "first"}.thread
          local function sends(brief) return function() return agent{thread = one, brief = brief}.reply end end
          say(table.concat(parallel{sends("this"), sends("that")}, "; "))
        end)"#,
    );
    assert_eq!(last_said(&ended), Some("this, answered; that, answered"));
    assert_eq!(briefs, ["first", "that", "this"]);
}

#[test]
fn a_workflow_another_started_goes_on_after_a_restart_and_gives_its_result_to_the_one_that_waits() {
    let (path, briefs) = (SocketPath::new(), Briefs::default());
    let (run, folder) = holds(&path, || agents(&briefs), &["Agents"], STARTS_OTHER);
    let id = run.block_on(async {
        let id = begin(&path, &folder, "one").await;
        until("the brief the other holds", async || (briefs.lock().unwrap().len() == 2).then_some(())).await;
        id
    });
    run.kill();
    let run = Run::start(&path, agents(&briefs));
    let ended = run.block_on(ended(&path, id));
    assert!(run.stop());

    assert_eq!(*briefs.lock().unwrap(), ["quick", "hold one", "hold one"]);
    assert_eq!(std::fs::read_to_string(folder.join("ran")).unwrap(), "before\nquick\nafter\n");
    assert_eq!(last_said(&ended), Some("It gave: hold one, answered"));
    assert_eq!(ended.tasks.len(), 1);
}

/// The daemon dies as the one that was given them is at work, whose run then fails and is resumed.
#[test]
fn the_values_two_workflows_hand_each_other_are_the_same_after_a_restart_and_once_a_failed_run_is_resumed() {
    let (path, briefs) = (SocketPath::new(), Briefs::default());
    let script = r#"
      local function shown(value)
        if type(value) ~= "table" then return math.type(value) == "float" and ("%.17g"):format(value) or tostring(value) end
        local each = {}
        for name, held in pairs(value) do each[#each + 1] = name .. "=" .. shown(held) end
        return "{" .. table.concat(each, " ") .. "}"
      end
      workflow("Holds", {steps = {"Agents"}}, function(task, values)
        if values then
          agent{agent = "holding", brief = "hold " .. shown(values)}
          agent{agent = "holding", brief = "fail " .. shown(values)}
          return "Landed", {merged = true, given = values}
        end
        local landed = run_workflow{name = "Other", task = "Land it", values = {
          pull = 1052, share = 1 / 11, left = {}, branch = {name = "docs/x", checks = {"build", {ok = false}}},
        }}
        return landed.result .. " " .. shown(landed.values) .. " " .. tostring(values)
      end)"#;
    let (run, folder) = holds(&path, || agents(&briefs), &["Agents"], script);
    assert!(run.stop());
    keep(&path, 1, script);
    let run = Run::start(&path, agents(&briefs));
    let id = run.block_on(async {
        let id = begin(&path, &folder, "go").await;
        until("the brief the other holds", async || (briefs.lock().unwrap().len() == 1).then_some(())).await;
        id
    });
    run.kill();
    let run = Run::start(&path, agents(&briefs));
    let ended = run.block_on(async {
        assert_eq!(ended(&path, id).await.items.last().unwrap().kind, ItemKind::Failure);
        resume(&path, id).await.unwrap();
        ended(&path, id).await
    });
    assert!(run.stop());

    let values = "{branch={checks={1=build 2={ok=false}} name=docs/x} left={} pull=1052 share=0.090909090909090912}";
    assert_eq!(last_said(&ended), Some(&*format!("Landed {{given={values} merged=true}} nil")));
    let (held, failed) = (format!("hold {values}"), format!("fail {values}"));
    assert_eq!(*briefs.lock().unwrap(), [held.clone(), held, failed.clone(), failed]);
    assert_eq!(ended.tasks.len(), 2);
}

#[test]
fn what_a_workflow_said_is_never_taken_for_its_result_by_the_one_that_started_it() {
    let (path, briefs) = (SocketPath::new(), Briefs::default());
    let (run, folder) = holds(&path, || agents(&briefs), &["Agents"], STARTS_OTHER);
    let ended = run.block_on(async { ended(&path, begin(&path, &folder, "find nothing").await).await });
    assert!(run.stop());
    assert_eq!(last_said(&ended), Some("It gave: nil"));
}

#[test]
fn a_workflow_that_starts_itself_runs_once() {
    let (ended, briefs) = ran_through(STARTS_ITSELF);
    assert_eq!(briefs, ["go"]);
    assert_eq!(ended.items.last().unwrap().kind, ItemKind::Failure);
}

/// The daemon dies once it has taken the answer and before the agent's turn has ended.
#[test]
fn an_answer_an_agent_handed_in_outlives_the_daemon_and_the_agent_is_not_asked_again() {
    let path = SocketPath::new();
    let agents = || tools::agents(&path, Duration::ZERO).0;
    let script = format!(
        r#"workflow("Holds", {{steps = {{"Agents"}}}}, function()
          local shape = {{verdict = {{"ship", "revise"}}, findings = {{{{line = "number"}}}}}}
          local answer = agent{{agent = "claude", brief = "{HOLD}", answer = shape}}.answer
          say(answer.verdict .. " " .. #answer.findings .. " " .. answer.findings[1].line)
        end)"#
    );
    let (run, folder) = holds(&path, agents, &["Agents"], &script);
    let id = run.block_on(async {
        let id = begin(&path, &folder, "go").await;
        let mut agent = Bridged::start(&tools::server(&path).await);
        agent.initialize().await;
        for (verdict, refused) in [("perhaps", true), ("revise", false)] {
            let answer = serde_json::json!({"verdict": verdict, "findings": [{"line": 7}]});
            let call = serde_json::json!({"name": "submit_answer", "arguments": {"answer": answer}});
            let said = agent.ask("tools/call", call).await;
            assert_eq!(said["result"]["isError"], refused, "{said}");
        }
        id
    });
    run.kill();
    let run = Run::start(&path, agents());
    let ended = run.block_on(ended(&path, id));
    assert!(run.stop());

    assert_eq!(last_said(&ended), Some("revise 1 7"), "{:?}", ended.items);
    assert_eq!(ended.tasks.len(), 1);
}

async fn resume(path: &SocketPath, thread: ThreadId) -> Result<(), String> {
    let mut client = Client::join(&path.0).await;
    client.call(request::ResumeRun { thread }).await.map_err(|failure| failure.message)
}

fn steps(thread: &Thread) -> Vec<TodoState> {
    let list = thread.items.iter().rfind(|item| item.kind == ItemKind::Todos).unwrap();
    list.todos.iter().map(|todo| todo.state).collect()
}

#[test]
fn a_failed_run_resumed_gives_only_the_agent_that_failed_its_brief_again_even_where_the_daemon_dies_meanwhile() {
    let (path, briefs) = (SocketPath::new(), Briefs::default());
    let (run, folder) = holds(&path, || agents(&briefs), &["Agents", "Commands"], FAILS);
    let id = run.block_on(async {
        let id = begin(&path, &folder, "first").await;
        assert_eq!(steps(&ended(&path, id).await), [TodoState::Failed, TodoState::Pending]);
        resume(&path, id).await.unwrap();
        until("the brief it holds", async || briefs.lock().unwrap().contains(&"hold".to_owned()).then_some(())).await;
        id
    });
    run.kill();
    let run = Run::start(&path, agents(&briefs));
    let ended = run.block_on(ended(&path, id));
    assert!(run.stop());

    assert_eq!(sorted(&briefs), ["beside", "fail", "fail", "first", "hold", "hold", "under"]);
    assert_eq!(steps(&ended), [TodoState::Done; 2]);
    assert_eq!(last_said(&ended), Some("It went through"));
}

#[test]
fn a_run_that_failed_on_its_script_goes_on_with_the_script_mended_and_not_with_one_that_does_something_else() {
    let script = |brief: &str, then: &str| {
        format!(
            r#"workflow("Holds", {{steps = {{"Agents"}}}}, function()
              agent{{agent = "holding", brief = "{brief}"}}
              local last = agent{{agent = "holding", brief = "last"}}
              {then}
            end)"#
        )
    };
    let (path, briefs) = (SocketPath::new(), Briefs::default());
    let (run, folder) = holds(&path, || agents(&briefs), &["Agents"], &script("first", "say(last.answer.verdict)"));
    let id = run.block_on(async {
        let id = begin(&path, &folder, "go").await;
        ended(&path, id).await;
        id
    });
    assert!(run.stop());

    keep(&path, 0, &script("another", "say(last.reply)"));
    let run = Run::start(&path, agents(&briefs));
    run.block_on(resume(&path, id)).unwrap_err();
    assert!(run.stop());

    keep(&path, 0, &script("first", "say(last.reply)"));
    let run = Run::start(&path, agents(&briefs));
    let ended = run.block_on(async {
        resume(&path, id).await.unwrap();
        ended(&path, id).await
    });
    assert!(run.stop());
    assert_eq!(last_said(&ended), Some("last, answered"));
    assert_eq!(*briefs.lock().unwrap(), ["first", "last"]);
}

/// Without its folder it is not resumed, and is left to be once the folder is back.
#[test]
fn a_run_that_failed_on_what_another_workflow_gave_it_has_that_workflow_run_again_as_it_is_resumed() {
    let (path, briefs) = (SocketPath::new(), Briefs::default());
    let script = r#"workflow("Holds", {steps = {"Agents"}}, function()
      local found = run_workflow{name = "Other", task = "check"}.result
      if found ~= "clean" then error("It is " .. found) end
      say("It is clean")
    end)"#;
    let (run, folder) = holds(&path, || agents(&briefs), &["Agents"], script);
    let away = folder.with_extension("away");
    let ended = run.block_on(async {
        let id = begin(&path, &folder, "go").await;
        ended(&path, id).await;
        std::fs::write(folder.join("mended"), "").unwrap();
        std::fs::rename(&folder, &away).unwrap();
        resume(&path, id).await.unwrap_err();
        std::fs::rename(&away, &folder).unwrap();
        resume(&path, id).await.unwrap();
        ended(&path, id).await
    });
    assert!(run.stop());
    assert_eq!(last_said(&ended), Some("It is clean"));
}

#[test]
fn a_run_that_could_not_go_on_after_a_restart_is_not_taken_up_by_the_next_message() {
    let (path, briefs) = (SocketPath::new(), Briefs::default());
    let script = r#"workflow("Holds", {steps = {"Agents"}}, function(task)
      say(agent{agent = "holding", brief = task}.reply)
    end)"#;
    let (run, folder) = holds(&path, || agents(&briefs), &["Agents"], script);
    let id = run.block_on(async {
        let id = begin(&path, &folder, "hold").await;
        until("the brief it holds", async || (briefs.lock().unwrap().len() == 1).then_some(())).await;
        id
    });
    run.kill();
    let away = folder.with_extension("away");
    std::fs::rename(&folder, &away).unwrap();
    let run = Run::start(&path, agents(&briefs));
    run.block_on(async {
        ended(&path, id).await;
        std::fs::rename(&away, &folder).unwrap();
        Client::join(&path.0).await.say_on(id, "next", None).await;
        let said = async || last_said(&thread(&path, id).await).map(str::to_owned);
        assert_eq!(until("what it says", said).await, "next, answered");
    });
    assert!(run.stop());
}

const ELSEWHERE: &str = r#"
workflow("Holds", {steps = {"Commands"}}, function()
  local ran = run("echo ran >> ran; while [ ! -e go ]; do sleep 0.05; done; echo finished", {machine = "build-box"})
  say(ran.output .. ": " .. read("ran", {machine = "build-box"}))
end)
"#;

/// The daemon at `here` with the workflow, paired with one at `far` that it knows as build-box and that has a project of
/// the same repository. Each comes with the agents it has. The folders are the project's on each.
fn with_another_machine(
    (here, agents): (&SocketPath, impl Fn() -> Agents),
    (far, agents_there): (&SocketPath, Agents),
    steps: &[&str],
    script: &str,
) -> (Run, PathBuf, PathBuf) {
    let clone = |path: &SocketPath| {
        let folder = empty_repository(path, "project");
        git(&folder, &["remote", "add", "origin", "https://example.com/org/project.git"]);
        folder
    };
    let (_, there) = (clone(here), clone(far));
    let (run, folder) = holds(here, agents, steps, script);
    start_daemon_listening(far, agents_there, "127.0.0.1:0".parse().unwrap());
    run.block_on(async {
        let added = request::AddProject { folder: there.to_str().unwrap().to_owned() };
        Client::join(&far.0).await.call(added).await.unwrap_or_else(|failure| panic!("{}", failure.message));
        let (code, address) = code_from(far, "origin").await;
        let pair =
            MachinesRequest::Pair { access: None, name: "build-box".to_owned(), address, alternates: vec![], code };
        assert_eq!(Client::ask_machines(&here.0, &pair).await, MachinesAnswer::Done);
    });
    (run, folder, there)
}

/// A matching local project number and folder name on another machine can belong to unrelated work.
#[test]
fn a_workflow_reads_from_the_linked_project_even_with_no_git_and_a_namesake() {
    let (here, far) = (SocketPath::new(), SocketPath::new());
    let script = r#"workflow("Holds", {steps = {"Read"}}, function()
        say(read("marker", {machine = "build-box"}))
    end)"#;
    let (run, folder) = holds(&here, Agents::new, &["Read"], script);
    start_daemon_listening(&far, Agents::new(), "127.0.0.1:0".parse().unwrap());
    let finished = run.block_on(async {
        let mut other = Client::join(&far.0).await;
        let decoy = far.folder().join("project");
        other.call(request::AddProject { folder: decoy.to_str().unwrap().to_owned() }).await.unwrap();
        std::fs::write(decoy.join("marker"), "unrelated").unwrap();
        let target = far.folder().join("copy");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("marker"), "linked").unwrap();
        let (code, address) = code_from(&far, "origin").await;
        let pair =
            MachinesRequest::Pair { access: None, name: "build-box".to_owned(), address, alternates: vec![], code };
        assert_eq!(Client::ask_machines(&here.0, &pair).await, MachinesAnswer::Done);
        let home = Client::join(&here.0)
            .await
            .workspace()
            .await
            .projects
            .into_iter()
            .find(|p| Path::new(&p.folder) == folder)
            .unwrap();
        let asked = request::ProjectCheckout {
            identity: home.identity,
            register: true,
            remote: String::new(),
            folder: Some(target.to_str().unwrap().to_owned()),
        };
        Client::join_on(&here.0, "build-box").await.call(asked).await.unwrap();
        ended(&here, begin(&here, &folder, "go").await).await
    });
    assert!(run.stop());
    assert_eq!(last_said(&finished), Some("linked"));
}

/// The run's daemon dies while the command runs on the other machine, which goes on with it.
#[test]
fn a_command_on_another_machine_runs_there_once_though_the_runs_daemon_restarts_meanwhile() {
    let (here, far) = (SocketPath::new(), SocketPath::new());
    let (run, folder, there) =
        with_another_machine((&here, Agents::new), (&far, Agents::new()), &["Commands"], ELSEWHERE);
    let id = run.block_on(async {
        let id = begin(&here, &folder, "go").await;
        until("the command there", async || there.join("ran").exists().then_some(())).await;
        id
    });
    run.kill();
    let run = Run::start(&here, Agents::new());
    std::fs::write(there.join("go"), "").unwrap();
    let ended = run.block_on(ended(&here, id));
    assert!(run.stop());

    assert_eq!(last_said(&ended), Some("finished: ran\n"));
    assert!(!folder.join("ran").exists());
}

const GIVEN_ONE_BY_ONE: &str = r#"
workflow("Holds", {steps = {"Commands"}}, function()
  local value = "two  spaces, 'single', \"double\", $HOME `id` $(id) ; \\n *\nnext line"
  for _, where in ipairs{{}, {machine = "build-box"}} do
    say(tostring(run({"printf", "%s\n", value, "", 4}, where).output == value .. "\n\n4"))
  end
end)
"#;

/// A value that a shell read would run something nobody wrote, or reach the program as another one.
#[test]
fn a_program_is_given_each_argument_as_the_script_wrote_it_here_and_on_another_machine() {
    let (here, far) = (SocketPath::new(), SocketPath::new());
    let (run, folder, _) =
        with_another_machine((&here, Agents::new), (&far, Agents::new()), &["Commands"], GIVEN_ONE_BY_ONE);
    let ended = run.block_on(async { ended(&here, begin(&here, &folder, "go").await).await });
    assert!(run.stop());

    let said = ended.items.iter().filter(|item| item.kind == ItemKind::AssistantText).map(|item| &*item.text);
    assert_eq!(said.collect::<Vec<_>>(), ["true", "true"]);
}

const AGENTS_ELSEWHERE: &str = r#"
workflow("Holds", {steps = {"Agents"}}, function()
  local here = agent{agent = "holding", brief = "here"}
  agent{machine = "build-box", brief = "one"}
  local two = agent{machine = "build-box", agent = "holding", brief = "two"}
  local again = agent{thread = two.thread, brief = "two again"}
  say(again.reply .. "; " .. agent{thread = here.thread, brief = "here again"}.reply)
end)
"#;

/// Each machine numbers its threads alone, so the second agent started there has the number of the one started here.
/// A brief that went by the number alone would be answered by the wrong agent, and nothing would say so.
#[test]
fn an_agent_on_another_machine_is_given_its_briefs_there_and_the_script_has_its_replies() {
    let (path, far) = (SocketPath::new(), SocketPath::new());
    let (here, there) = (Briefs::default(), Briefs::default());
    let (run, folder, _) =
        with_another_machine((&path, || agents(&here)), (&far, agents(&there)), &["Agents"], AGENTS_ELSEWHERE);
    let (ended, started_there) = run.block_on(async {
        let ended = ended(&path, begin(&path, &folder, "go").await).await;
        (ended, Client::join(&far.0).await.workspace().await.threads.len())
    });
    assert!(run.stop());

    assert_eq!(last_said(&ended), Some("two again, answered; here again, answered"), "{:?}", ended.items);
    assert_eq!(*here.lock().unwrap(), ["here", "here again"]);
    assert_eq!(*there.lock().unwrap(), ["one", "two", "two again"]);
    assert_eq!(started_there, 2);
}

/// The agent hands in to the daemon of its own machine, which has no run of its own that waits: the run's daemon asks
/// it for the answer. The run's daemon dies once it has taken the answer and before the agent's turn has ended.
#[test]
fn an_answer_handed_in_on_another_machine_reaches_the_run_and_outlives_its_daemon() {
    let (path, far) = (SocketPath::new(), SocketPath::new());
    let script = format!(
        r#"workflow("Holds", {{steps = {{"Agents"}}}}, function()
          local shape = {{verdict = {{"ship", "revise"}}}}
          local asked = agent{{machine = "build-box", agent = "claude", brief = "{WAIT}", answer = shape}}
          say(asked.answer.verdict .. ", " .. asked.reply)
        end)"#
    );
    let there = tools::agents(&far, Duration::ZERO).0;
    let (run, folder, _) = with_another_machine((&path, Agents::new), (&far, there), &["Agents"], &script);
    let id = run.block_on(async {
        let id = begin(&path, &folder, "go").await;
        let mut agent = Bridged::start(&tools::server(&far).await);
        agent.initialize().await;
        for (verdict, refused) in [("perhaps", true), ("revise", false)] {
            let call = serde_json::json!({"name": "submit_answer", "arguments": {"answer": {"verdict": verdict}}});
            let said = agent.ask("tools/call", call).await;
            assert_eq!(said["result"]["isError"], refused, "{said}");
        }
        id
    });
    run.kill();
    let run = Run::start(&path, Agents::new());
    tools::let_go(&far);
    let (ended, briefs) = run.block_on(async {
        let ended = ended(&path, id).await;
        let held = Client::join(&far.0).await.workspace().await.threads[0].id;
        let briefs = thread(&far, held).await.items.into_iter().filter(|item| item.kind == ItemKind::UserMessage);
        (ended, briefs.count())
    });
    assert!(run.stop());

    assert_eq!(last_said(&ended), Some("revise, Done."), "{:?}", ended.items);
    assert_eq!(briefs, 1, "the agent was given its brief again");
}

/// Answers a brief once it is let go.
struct Gated(Briefs, Arc<tokio::sync::Semaphore>);

impl Agent for Gated {
    fn run_turn<'a>(&'a mut self, start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        let TurnStart::Message(brief) = start else { unreachable!("it is never woken") };
        self.0.lock().unwrap().push(brief.to_owned());
        Box::pin(async move {
            turn.taken_up();
            self.1.acquire().await.expect("the gate stays open").forget();
            turn.say(ItemKind::AssistantText, &format!("{brief}, answered"));
            Ok(())
        })
    }
}

const GATED_ELSEWHERE: &str = r#"
workflow("Holds", {steps = {"Agents"}}, function()
  local first = agent{machine = "build-box", agent = "gated", brief = "first"}
  say(first.reply .. "; " .. agent{thread = first.thread, brief = "second"}.reply)
end)
"#;

/// An agent there works on while the daemon here is away, so its brief given again would have it do the work twice.
#[test]
fn an_agent_on_another_machine_is_not_given_a_brief_again_when_the_daemon_of_its_run_restarts() {
    let (path, far) = (SocketPath::new(), SocketPath::new());
    let (briefs, let_go) = (Briefs::default(), Arc::new(tokio::sync::Semaphore::new(0)));
    let gated = {
        let (briefs, let_go) = (briefs.clone(), let_go.clone());
        Agents::new().register("gated", move |_, _| Box::new(Gated(briefs.clone(), let_go.clone())))
    };
    let (mut run, folder, _) = with_another_machine((&path, Agents::new), (&far, gated), &["Agents"], GATED_ELSEWHERE);
    let id = run.block_on(begin(&path, &folder, "go"));
    for held in 1..=2 {
        run.block_on(until("the brief it holds there, as a task of the run", async || {
            let tasks = thread(&path, id).await.tasks.len();
            (briefs.lock().unwrap().len() == held && tasks == held).then_some(())
        }));
        run.kill();
        run = Run::start(&path, Agents::new());
        let_go.add_permits(1);
    }
    // A brief given again is answered too, so that it shows below and holds up nothing.
    let_go.add_permits(2);
    let ended = run.block_on(ended(&path, id));
    assert!(run.stop());

    assert_eq!(*briefs.lock().unwrap(), ["first", "second"]);
    assert_eq!(last_said(&ended), Some("first, answered; second, answered"), "{:?}", ended.items);
}
