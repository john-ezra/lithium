use super::Caller;
use super::arguments::{invalid, text};
use super::mcp::{Access, CallFuture, Failure, NOT_ACTIVE, Tool};
use crate::delegation::{held_speed, within};
use crate::schedules::{self, ScheduleRequest, Trigger, time};
use crate::thread::Thread;
use crate::workflows::no_such;
use lithium_protocol::{
    ProjectId, RunStatus, RuntimeMode, Schedule, ScheduleId, ScheduledTask, Selection, ThreadId, ThreadMode,
    WORKFLOW_AGENT,
};
use serde_json::{Map, Value, json};
use std::sync::Arc;

/// In characters. `REQUEST_LIMIT` is for the key a call may be named by.
const PROMPT_LIMIT: usize = 120_000;
const TITLE_LIMIT: usize = 512;
const REQUEST_LIMIT: usize = 256;

const SCHEDULES: &str =
    "Trigger: {type:'interval',everyMs}, {type:'fixed_time',timeOfDay,weekdays?}, or {type:'once',runAt}.";

pub(super) const SCHEDULE: Tool = Tool {
    name: "schedule_task",
    title: "Schedule a task",
    description: "Create scheduled work that runs with no turn active, from `prompt` and object `schedule`. \
                  `scheduledTaskId` updates only given fields; `enabled=false` pauses. `workflowId` runs a \
                  workflow instead of an agent. Report next run time.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "projectId": {"type": "integer", "minimum": 0, "description": "Default: this thread's project."},
                "prompt": {"type": "string", "minLength": 1, "maxLength": PROMPT_LIMIT},
                "schedule": {
                    "description": SCHEDULES,
                    "anyOf": [
                        {"type": "object", "properties": {
                            "type": {"const": "interval"},
                            "everyMs": {"type": "integer", "minimum": lithium_protocol::SHORTEST_INTERVAL},
                        }, "required": ["type", "everyMs"]},
                        {"type": "object", "properties": {
                            "type": {"const": "fixed_time"},
                            "timeOfDay": {"type": "string", "description": "Local time as HH:MM, such as 09:30."},
                            "weekdays": {"type": "array", "items": {"type": "integer", "minimum": 0, "maximum": 6,
                                "description": "Weekday. 0 is Sunday, 6 is Saturday."}, "description": "Default: every day."},
                        }, "required": ["type", "timeOfDay"]},
                        {"type": "object", "properties": {
                            "type": {"const": "once"},
                            "runAt": {"type": "string", "description": "An ISO date and time with an offset."},
                        }, "required": ["type", "runAt"]},
                        {"type": "string", "description": "JSON-text schedule. Prefer the object form."},
                    ],
                },
                "title": {"type": "string", "maxLength": TITLE_LIMIT},
                "enabled": {"type": "boolean", "description": "Default true."},
                "bindToCurrentThread": {"type": "boolean", "description": "Use this thread’s settings when the turn \
                    starts, or open a new thread with the task’s saved settings. Defaults to true in this project \
                    and false elsewhere. Updates keep the current choice."},
                "workflowId": {"type": "string", "minLength": 1, "description": "Runs this workflow of the \
                    project's, as `project_workflow` lists it, with `prompt` as its task. Each run is a thread of its \
                    own, so it cannot be bound to a thread."},
                "clientRequestId": {"type": "string", "maxLength": REQUEST_LIMIT,
                    "description": "Reuse it to retry the same call. A new call gets a new key."},
                "scheduledTaskId": {"type": "integer", "minimum": 1},
            },
            "additionalProperties": false,
        })
    },
    access: Access::Acts,
    open_world: false,
    call: schedule,
};

pub(super) const LIST: Tool = Tool {
    name: "list_scheduled_tasks",
    title: "List scheduled tasks",
    description: "List scheduled tasks. Omit `projectId` for this thread's project. Pass a `scheduledTaskId` to \
                  `schedule_task` or `delete_scheduled_task`. In a scheduled run, do not call this to find your task. \
                  Do the prompt.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "projectId": {"type": "integer", "minimum": 0, "description": "Default: your thread's project."},
                "scheduledTaskId": {"type": "integer", "minimum": 1},
            },
            "additionalProperties": false,
        })
    },
    access: Access::Reads,
    open_world: false,
    call: list,
};

pub(super) const DELETE: Tool = Tool {
    name: "delete_scheduled_task",
    title: "Delete a scheduled task",
    description: "Delete one scheduled task by `scheduledTaskId`. It stops at once. To pause instead, use \
                  `schedule_task` with `enabled=false`.",
    input: || {
        json!({
            "type": "object",
            "properties": {"scheduledTaskId": {"type": "integer", "minimum": 1}},
            "required": ["scheduledTaskId"],
            "additionalProperties": false,
        })
    },
    access: Access::Acts,
    open_world: false,
    call: delete,
};

pub(super) const RUN_NOW: Tool = Tool {
    name: "run_scheduled_task_now",
    title: "Run a scheduled task now",
    description: "Run one scheduled task now. Needs a full-access or default caller. Returns its thread, or null if \
                  not started. Success means started, not finished.",
    input: || {
        json!({
            "type": "object",
            "properties": {"taskId": {"type": "integer", "minimum": 1}},
            "required": ["taskId"],
            "additionalProperties": false,
        })
    },
    access: Access::Acts,
    open_world: false,
    call: run_now,
};

fn schedule(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let parent = calling(&caller)?;
        let prompt = text(&arguments, "prompt", PROMPT_LIMIT)?.filter(|prompt| !prompt.trim().is_empty());
        let schedule = arguments.get("schedule").filter(|given| !given.is_null()).map(schedule_of).transpose()?;
        let title = text(&arguments, "title", TITLE_LIMIT)?.filter(|title| !title.trim().is_empty());
        let enabled = boolean(&arguments, "enabled")?;
        let bind = boolean(&arguments, "bindToCurrentThread")?;
        let workflow = text(&arguments, "workflowId", usize::MAX)?;
        let project = match arguments.get("projectId") {
            None | Some(Value::Null) => parent.project(),
            Some(given) => {
                ProjectId(given.as_u64().ok_or_else(|| invalid("`projectId` must be a number.".to_owned()))?)
            }
        };
        if let Some(id) = task_id(&arguments, "scheduledTaskId")? {
            let changes = Changes { prompt, schedule, title, enabled, bind, workflow };
            return update(&caller, &parent, id, changes).await.map(|task| summary(&task));
        }
        let (Some(prompt), Some(schedule)) = (prompt, schedule) else {
            return Err(invalid("A new scheduled task needs `prompt` and `schedule`.".to_owned()));
        };
        if let Some(id) = &workflow {
            runs_apart(&caller, project, id, bind)?;
        }
        let bind = bind.unwrap_or(workflow.is_none() && project == parent.project());
        if bind && project != parent.project() {
            let message = "bindToCurrentThread binds to this thread, which belongs to a different project.";
            return Err(invalid(message.to_owned()));
        }
        let (agent, mut selection) = match workflow {
            Some(id) => (WORKFLOW_AGENT.to_owned(), Some(running(id, &parent.selection().unwrap_or_default()))),
            None => (parent.runs_on().0, parent.selection()),
        };
        let accounts = caller.daemon.accounts().listed(caller.daemon.agents());
        if let Some(speed) = held_speed(&caller.daemon, &accounts, &agent) {
            selection.get_or_insert_default().options.extend([speed]);
        }
        let asked = ScheduleRequest {
            title,
            prompt,
            schedule,
            enabled: enabled.unwrap_or(true),
            project,
            thread_mode: if bind { ThreadMode::Continue } else { ThreadMode::NewThread },
            thread: bind.then(|| parent.id()),
            worktree: !bind,
            agent,
            selection,
            request: text(&arguments, "clientRequestId", REQUEST_LIMIT)?
                .map(|request| format!("{}:{request}", parent.id().0)),
        };
        let failed =
            |error| Failure { code: "orchestration_error", message: format!("Could not schedule task: {error}") };
        let task = schedules::add(&caller.daemon, asked).await.map_err(failed)?;
        Ok(summary(&task))
    })
}

struct Changes {
    prompt: Option<String>,
    schedule: Option<Schedule>,
    title: Option<String>,
    enabled: Option<bool>,
    bind: Option<bool>,
    workflow: Option<String>,
}

/// In the modes `held` has.
fn running(workflow: String, held: &Selection) -> Selection {
    Selection { model: Some(workflow), mode: held.mode, plan: held.plan, ..Selection::default() }
}

fn runs_apart(caller: &Caller, project: ProjectId, workflow: &str, bind: Option<bool>) -> Result<(), Failure> {
    if bind == Some(true) {
        return Err(invalid("A workflow runs in threads of its own. Omit bindToCurrentThread.".to_owned()));
    }
    let known = caller.daemon.workflows().chosen(project, Some(workflow)).is_some();
    known.then_some(()).ok_or_else(|| Failure { code: "not_found", message: no_such(workflow) })
}

async fn update(caller: &Caller, parent: &Thread, id: ScheduleId, changes: Changes) -> Result<ScheduledTask, Failure> {
    let existing = permitted(caller, parent, id)?;
    let bind = match &changes.workflow {
        Some(workflow) => {
            runs_apart(caller, existing.project, workflow, changes.bind)?;
            Some(false)
        }
        None if changes.bind == Some(true) && existing.agent == WORKFLOW_AGENT => {
            return Err(invalid("This task runs a workflow, which runs in threads of its own.".to_owned()));
        }
        None => changes.bind,
    };
    if bind == Some(true) && existing.project != parent.project() {
        let message = "bindToCurrentThread binds to this thread, which belongs to a different project.";
        return Err(invalid(message.to_owned()));
    }
    let apart = bind == Some(false) && schedules::holds_worktrees(&caller.daemon, existing.project).await;
    let now = time::now();
    let updated = caller.daemon.schedules().update(id, |task| {
        if let Some(schedule) = &changes.schedule {
            schedules::check(schedule)?;
        }
        let rescheduled = changes.schedule.as_ref().is_some_and(|schedule| !time::same(schedule, &task.schedule))
            || changes.enabled.is_some_and(|enabled| enabled != task.enabled);
        task.prompt = changes.prompt.as_deref().map_or(task.prompt.clone(), |prompt| prompt.trim().to_owned());
        task.title = changes.title.as_deref().map_or(task.title.clone(), |title| title.trim().to_owned());
        task.schedule = changes.schedule.clone().unwrap_or_else(|| task.schedule.clone());
        task.enabled = changes.enabled.unwrap_or(task.enabled);
        if let Some(workflow) = &changes.workflow {
            task.agent = WORKFLOW_AGENT.to_owned();
            task.selection = Some(running(workflow.clone(), &task.selection.clone().unwrap_or_default()));
        }
        if let Some(bind) = bind {
            let was_bound = task.thread.is_some();
            task.thread = bind.then(|| parent.id());
            task.thread_mode = if bind { ThreadMode::Continue } else { ThreadMode::NewThread };
            if was_bound != bind {
                task.worktree = apart;
            }
        }
        if rescheduled {
            schedules::future_once(task, now)?;
            task.next_run_at = time::next_run(task, now);
        }
        task.updated_at = now;
        Ok(())
    });
    updated.map_err(|error| Failure {
        code: "orchestration_error",
        message: format!("Could not update scheduled task: {error}"),
    })
}

fn list(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let project = match arguments.get("projectId") {
            None | Some(Value::Null) => caller.daemon.thread(caller.thread).map(|thread| thread.project()),
            Some(given) => {
                Some(ProjectId(given.as_u64().ok_or_else(|| invalid("`projectId` must be a number.".to_owned()))?))
            }
        };
        let only = task_id(&arguments, "scheduledTaskId")?;
        let tasks: Vec<Value> = caller
            .daemon
            .schedules()
            .list()
            .iter()
            .filter(|task| project.is_none_or(|project| task.project == project) && only.is_none_or(|id| task.id == id))
            .map(summary)
            .collect();
        Ok(json!({"tasks": tasks}))
    })
}

fn delete(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let parent = calling(&caller)?;
        let id = task_id(&arguments, "scheduledTaskId")?
            .ok_or_else(|| invalid("`scheduledTaskId` must be given.".to_owned()))?;
        permitted(&caller, &parent, id)?;
        caller.daemon.schedules().delete(id).map_err(|error| Failure {
            code: "orchestration_error",
            message: format!("Could not delete scheduled task: {error}"),
        })?;
        Ok(json!({"scheduledTaskId": id.0, "deleted": true}))
    })
}

fn run_now(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let parent = calling(&caller)?;
        let held = parent.selection().unwrap_or_default();
        if held.mode != RuntimeMode::FullAccess || held.plan {
            let message = "Changing projects or environment settings needs a live full-access/default calling thread \
                           or a full-access client.";
            return Err(Failure { code: "capability_denied", message: message.to_owned() });
        }
        let not_found = || invalid("The scheduled task was not found.".to_owned());
        let id = task_id(&arguments, "taskId")?.ok_or_else(not_found)?;
        let task = caller.daemon.schedules().get(id).ok_or_else(not_found)?;
        let ran = schedules::run(&caller.daemon, task, Trigger::Manual)
            .await
            .map_err(|message| Failure { code: "orchestration_error", message })?;
        let task = ran.task;
        Ok(json!({
            "taskId": task.id.0,
            "threadId": ran.thread.map(|thread| thread.0),
            "lastRunStatus": status_name(task.last_run_status),
            "lastRunError": task.last_run_error,
            "runCount": task.run_count,
            "nextRunAt": task.next_run_at.map(time::iso),
        }))
    })
}

fn calling(caller: &Caller) -> Result<Arc<Thread>, Failure> {
    let gone = || Failure { code: NOT_ACTIVE, message: "The thread this call comes from is gone.".to_owned() };
    caller.daemon.thread(caller.thread).ok_or_else(gone)
}

/// Only a task whose runs and bound thread use modes no broader than the caller's, so that a changed prompt runs no
/// work beyond what the caller may do.
fn permitted(caller: &Caller, parent: &Thread, id: ScheduleId) -> Result<ScheduledTask, Failure> {
    let not_found = || Failure { code: "task_not_found", message: format!("Scheduled task {} was not found.", id.0) };
    let task = caller.daemon.schedules().get(id).ok_or_else(not_found)?;
    let held = parent.selection().unwrap_or_default();
    let bound = task.thread.and_then(|thread| caller.daemon.thread(thread)).and_then(|thread| thread.selection());
    for runs_on in [Some(task.selection.clone().unwrap_or_default()), bound].into_iter().flatten() {
        within(&held, runs_on.mode, runs_on.plan)
            .map_err(|refusal| Failure { code: refusal.code, message: refusal.message })?;
    }
    Ok(task)
}

fn task_id(arguments: &Map<String, Value>, name: &str) -> Result<Option<ScheduleId>, Failure> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(given) => match given.as_u64() {
            Some(id) => Ok(Some(ScheduleId(id))),
            None => Err(invalid(format!("`{name}` must be the number of a scheduled task."))),
        },
    }
}

fn boolean(arguments: &Map<String, Value>, name: &str) -> Result<Option<bool>, Failure> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(given)) => Ok(Some(*given)),
        Some(_) => Err(invalid(format!("`{name}` must be true or false."))),
    }
}

/// Some programs send the schedule as its JSON text rather than an object.
fn schedule_of(given: &Value) -> Result<Schedule, Failure> {
    let unreadable = || invalid(format!("`schedule` must be one of these. {SCHEDULES}"));
    let object = match given {
        Value::Object(object) => object.clone(),
        Value::String(text) => serde_json::from_str(text).map_err(|_| unreadable())?,
        _ => return Err(unreadable()),
    };
    let schedule = match object.get("type").and_then(Value::as_str) {
        Some("interval") => {
            let every_ms = object.get("everyMs").and_then(Value::as_u64);
            Schedule::Interval {
                every_ms: every_ms
                    .ok_or_else(|| invalid("`everyMs` must be a whole number of milliseconds.".to_owned()))?,
            }
        }
        Some("fixed_time") => {
            let time_of_day = object.get("timeOfDay").and_then(Value::as_str).unwrap_or_default().trim().to_owned();
            let weekdays = match object.get("weekdays") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(days)) => days
                    .iter()
                    .map(|day| day.as_u64().filter(|day| *day <= 6).and_then(|day| u8::try_from(day).ok()))
                    .collect::<Option<Vec<u8>>>()
                    .ok_or_else(|| invalid("Each weekday must be from 0, Sunday, to 6, Saturday.".to_owned()))?,
                Some(_) => return Err(invalid("`weekdays` must be a list of weekdays.".to_owned())),
            };
            Schedule::FixedTime { time_of_day, weekdays }
        }
        Some("once") => {
            let run_at = object.get("runAt").and_then(Value::as_str).and_then(time::from_iso);
            Schedule::Once {
                run_at: run_at
                    .ok_or_else(|| invalid("`runAt`: Expected an ISO date and time with an offset.".to_owned()))?,
            }
        }
        _ => return Err(unreadable()),
    };
    schedules::check(&schedule).map_err(invalid)?;
    Ok(schedule)
}

fn summary(task: &ScheduledTask) -> Value {
    let schedule = match &task.schedule {
        Schedule::Interval { every_ms } => json!({"type": "interval", "everyMs": every_ms}),
        Schedule::FixedTime { time_of_day, weekdays } if weekdays.is_empty() => {
            json!({"type": "fixed_time", "timeOfDay": time_of_day})
        }
        Schedule::FixedTime { time_of_day, weekdays } => {
            json!({"type": "fixed_time", "timeOfDay": time_of_day, "weekdays": weekdays})
        }
        Schedule::Once { run_at } => json!({"type": "once", "runAt": time::iso(*run_at)}),
    };
    json!({
        "scheduledTaskId": task.id.0,
        "title": task.title,
        "prompt": task.prompt,
        "enabled": task.enabled,
        "projectId": task.project.0,
        "workflowId": task.selection.as_ref().filter(|_| task.agent == WORKFLOW_AGENT).map(|on| &on.model),
        "boundThreadId": task.thread.map(|thread: ThreadId| thread.0),
        "freshSession": false,
        "schedule": schedule,
        "nextRunAt": task.next_run_at.map(time::iso),
        "lastRunStatus": status_name(task.last_run_status),
    })
}

fn status_name(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Never => "never",
        RunStatus::Running => "running",
        RunStatus::Succeeded => "succeeded",
        RunStatus::Failed => "failed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Agents;
    use crate::agent::{Agent, Turn, TurnFuture, TurnStart};
    use crate::daemon::Daemon;
    use crate::git::Git;
    use crate::store::{Store, tests::TestDirectory};
    use crate::terminal::Terminals;
    use crate::test_agent::TestAgent;
    use crate::thread::SentMessage;
    use lithium_protocol::SendId;
    use tokio::sync::{Notify, mpsc};

    struct Report(mpsc::UnboundedSender<Selection>, Arc<Notify>);

    impl Agent for Report {
        fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                turn.handing_over()?;
                turn.taken_up();
                self.0.send(turn.selection()).unwrap();
                self.1.notified().await;
                Ok(())
            })
        }
    }

    #[tokio::test]
    async fn a_scheduled_prompt_and_its_tools_follow_a_mode_change_ahead_of_it_in_the_queue() {
        let home = TestDirectory::new();
        let store = Store::open(&home.0).unwrap();
        let (send, mut seen) = mpsc::unbounded_channel();
        let finish = Arc::new(Notify::new());
        let proceed = finish.clone();
        let agents = Agents::new().register_choosing(
            "test",
            move |_, _| Box::new(Report(send.clone(), proceed.clone())),
            TestAgent::lister(),
        );
        let daemon = Arc::new(
            Daemon::open(store, agents, Git::with_settings("/dev/null"), Terminals::with_shell(["/bin/false"]))
                .unwrap(),
        );
        let thread = daemon.start(SendId::new().unwrap(), None, home.0.to_str().unwrap(), None, None).await.unwrap();
        let caller = Caller { daemon: daemon.clone(), thread: thread.id() };
        thread.select(Selection { mode: RuntimeMode::ApprovalRequired, plan: true, ..Selection::default() });
        thread.send(SentMessage::typed("Schedule a check")).unwrap();
        seen.recv().await.unwrap();
        let args = json!({"prompt":"Check", "schedule":{"type":"interval","everyMs":60_000}});
        let made =
            (SCHEDULE.call)(caller.clone(), args.as_object().unwrap().clone()).await.map_err(|e| e.message).unwrap();
        let id = ScheduleId(made["scheduledTaskId"].as_u64().unwrap());
        let current = Selection { model: Some("second".to_owned()), ..Selection::default() };
        let mut next = SentMessage::typed("Start work");
        next.selection = Some(current.clone());
        thread.send(next).unwrap();
        let task = daemon.schedules().get(id).unwrap();
        schedules::run(&daemon, task, Trigger::Manual).await.unwrap();
        finish.notify_one();
        assert_eq!(seen.recv().await.unwrap(), current);
        finish.notify_one();

        assert_eq!(seen.recv().await.unwrap(), current);
        assert_eq!(caller.held().map_err(|e| e.message).unwrap(), current);
        finish.notify_one();
    }
}
