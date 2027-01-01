use super::{Draft, Trigger, no_such_task, run, time};
use crate::daemon::Daemon;
use crate::projects::no_such_project;
use lithium_protocol::{
    At, NewSchedule, Options, ProjectId, RunStatus, RuntimeMode, Schedule, ScheduleAct, ScheduleId, ScheduledTask,
    Selection, Source, ThreadId, ThreadMode, WORKFLOW_AGENT,
};
use std::sync::Arc;

const MADE_TITLE_LIMIT: usize = 80;

pub(crate) struct ScheduleRequest {
    pub title: Option<String>,
    pub prompt: String,
    pub schedule: Schedule,
    pub enabled: bool,
    pub project: ProjectId,
    pub thread_mode: ThreadMode,
    pub thread: Option<ThreadId>,
    pub worktree: bool,
    pub agent: String,
    pub selection: Option<Selection>,
    pub request: Option<String>,
}

/// A task that starts its threads in a worktree, of a project that [`holds_worktrees`] says holds none, starts them
/// without one instead.
pub(crate) async fn add(daemon: &Daemon, asked: ScheduleRequest) -> Result<ScheduledTask, String> {
    if let Some(made) = asked.request.as_deref().and_then(|request| daemon.schedules().made_by(request)) {
        return Ok(made);
    }
    check(&asked.schedule)?;
    let prompt = asked.prompt.trim().to_owned();
    if prompt.is_empty() {
        return Err("A scheduled task needs a prompt.".to_owned());
    }
    if daemon.project(asked.project).is_none() {
        return Err(no_such_project(asked.project));
    }
    if runs_no_workflow(daemon, asked.project, &asked.agent, asked.selection.as_ref()) {
        return Err("This project does not have that workflow.".to_owned());
    }
    let worktree = asked.worktree && asked.thread.is_none() && holds_worktrees(daemon, asked.project).await;
    let now = time::now();
    let mut task = ScheduledTask {
        id: ScheduleId::default(),
        title: title_of(asked.title.as_deref(), &prompt),
        prompt,
        enabled: asked.enabled,
        schedule: asked.schedule,
        project: asked.project,
        thread_mode: asked.thread_mode,
        thread: asked.thread,
        worktree,
        agent: asked.agent,
        selection: asked.selection,
        created_at: now,
        updated_at: now,
        next_run_at: None,
        last_run_at: None,
        last_run_status: RunStatus::Never,
        last_run_error: None,
        run_count: 0,
    };
    task.next_run_at = time::next_run(&task, now);
    future_once(&task, now)?;
    daemon.schedules().add(Draft { task, request: asked.request })
}

/// Whether it is to run a workflow that the project does not have, or has no longer.
pub(super) fn runs_no_workflow(
    daemon: &Daemon,
    project: ProjectId,
    agent: &str,
    selection: Option<&Selection>,
) -> bool {
    let model = selection.and_then(|selection| selection.model.as_deref());
    agent == WORKFLOW_AGENT && daemon.workflows().chosen(project, model).is_none()
}

/// Not where the project's folder is in no repository, as the scratch folder is.
pub(crate) async fn holds_worktrees(daemon: &Daemon, id: ProjectId) -> bool {
    match daemon.project(id) {
        Some(project) => daemon.in_repository(&project.folder).await,
        None => false,
    }
}

pub(crate) fn check(schedule: &Schedule) -> Result<(), String> {
    match schedule {
        Schedule::Interval { every_ms } if *every_ms < lithium_protocol::SHORTEST_INTERVAL => {
            Err(format!("`everyMs` must be at least {} (one minute).", lithium_protocol::SHORTEST_INTERVAL))
        }
        Schedule::FixedTime { time_of_day, .. } if time::time_of_day_of(time_of_day).is_none() => {
            Err("`timeOfDay` must be a local time as HH:MM, such as 09:30.".to_owned())
        }
        Schedule::FixedTime { weekdays, .. } if weekdays.iter().any(|day| *day > 6) => {
            Err("Each weekday must be from 0, Sunday, to 6, Saturday.".to_owned())
        }
        _ => Ok(()),
    }
}

pub(crate) fn future_once(task: &ScheduledTask, now: u64) -> Result<(), String> {
    match task.schedule {
        Schedule::Once { run_at } if task.enabled && run_at <= now => {
            Err("The run time has passed. Pick a time in the future.".to_owned())
        }
        _ => Ok(()),
    }
}

fn title_of(title: Option<&str>, prompt: &str) -> String {
    let given = title.map(str::trim).filter(|title| !title.is_empty());
    let first_line = || prompt.lines().map(str::trim).find(|line| !line.is_empty());
    match given.or_else(first_line) {
        Some(title) => title.chars().take(MADE_TITLE_LIMIT).collect::<String>().trim_end().to_owned(),
        None => "Scheduled task".to_owned(),
    }
}

/// Where it took effect: the tasks as counted once it is done, and the thread a run sent to or started.
pub(crate) async fn act(daemon: &Arc<Daemon>, act: ScheduleAct) -> Result<At, String> {
    let schedules = daemon.schedules();
    let thread = match act {
        ScheduleAct::Add { task } => add(daemon, user_task(daemon, task)?).await.map(|_| None),
        ScheduleAct::RunNow { task } => {
            let task = schedules.get(task).ok_or_else(|| no_such_task(task))?;
            run(daemon, task, Trigger::Manual).await.map(|run| run.thread)
        }
        ScheduleAct::Enable { task, enabled } => enable(daemon, task, enabled).map(|_| None),
        ScheduleAct::Delete { task } => schedules.delete(task).map(|()| None),
    }?;
    let ran = thread.and_then(|thread| daemon.thread(thread)).map(|thread| thread.at()).unwrap_or_default();
    Ok(At::of(Source::Schedules, schedules.count()).and(ran))
}

fn enable(daemon: &Daemon, id: ScheduleId, enabled: bool) -> Result<ScheduledTask, String> {
    let now = time::now();
    daemon.schedules().update(id, |task| {
        if task.enabled == enabled {
            return Ok(());
        }
        task.enabled = enabled;
        future_once(task, now)?;
        task.next_run_at = time::next_run(task, now);
        task.updated_at = now;
        Ok(())
    })
}

fn user_task(daemon: &Daemon, new: NewSchedule) -> Result<ScheduleRequest, String> {
    let project = daemon.project(new.project).ok_or_else(|| no_such_project(new.project))?;
    let (agent, started) = match new.agent {
        // No thread starts on one unasked, so the daemon has none to start it on.
        Some(agent) if agent == WORKFLOW_AGENT => (agent, Selection::default()),
        agent => daemon.starts_on(project, agent)?,
    };
    let started = match new.model {
        Some(model) if started.model.as_ref() != Some(&model) => {
            Selection { model: Some(model), options: Options::new(), ..started }
        }
        _ => started,
    };
    let selection = daemon.agents().chooses(&agent).then_some(Selection { mode: RuntimeMode::FullAccess, ..started });
    Ok(ScheduleRequest {
        title: new.title,
        prompt: new.prompt,
        schedule: new.schedule,
        enabled: true,
        project: new.project,
        thread_mode: ThreadMode::NewThread,
        thread: None,
        worktree: new.worktree,
        agent,
        selection,
        request: None,
    })
}
