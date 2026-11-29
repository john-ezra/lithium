//! What the user and agents ask of the scheduled tasks: making one, as T3 Code's `upsert` does a new one, and the
//! user's acts on them.

use super::{Draft, Trigger, no_such_task, run, time};
use crate::daemon::Daemon;
use crate::projects::no_such_project;
use lithium_protocol::{
    DefaultModel, NewSchedule, ProjectId, Remembered, RunStatus, RuntimeMode, Schedule, ScheduleAct, ScheduleId,
    ScheduledTask, Selection, ThreadId, ThreadMode,
};
use std::sync::Arc;

/// The longest title made from a prompt's first line, in characters.
const MADE_TITLE_LIMIT: usize = 80;

/// A task asked for, before the daemon makes it.
pub(crate) struct Asked {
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

/// Makes the task `asked` describes, or finds the one the call it names made already. A task that starts its threads
/// in a worktree, of a project that [`holds_worktrees`] says holds none, starts them without one instead. The error
/// says, for the user, why it was not made.
pub(crate) async fn add(daemon: &Daemon, asked: Asked) -> Result<ScheduledTask, String> {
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

/// Whether a task of the project `id` that asks for each run's thread to start in a new worktree is given one: not
/// where the project's folder is in no repository, the scratch folder among them, which cannot hold a worktree, as
/// T3 Code has it. Such a task starts its threads as a start in the folder does, which for a thread without a
/// project is in a folder of its own.
pub(crate) async fn holds_worktrees(daemon: &Daemon, id: ProjectId) -> bool {
    match daemon.project(id) {
        Some(project) => daemon.in_repository(&project.folder).await,
        None => false,
    }
}

/// Refuses a schedule that could never run as it says, in words for the user.
pub(crate) fn check(schedule: &Schedule) -> Result<(), String> {
    match schedule {
        Schedule::Interval { every_ms: 0 } => Err("`everyMs` must be more than 0.".to_owned()),
        Schedule::FixedTime { time_of_day, .. } if time::time_of_day_of(time_of_day).is_none() => {
            Err("`timeOfDay` must be a local time as HH:MM, such as 09:30.".to_owned())
        }
        Schedule::FixedTime { weekdays, .. } if weekdays.iter().any(|day| *day > 6) => {
            Err("Each weekday must be from 0, Sunday, to 6, Saturday.".to_owned())
        }
        _ => Ok(()),
    }
}

/// Refuses a task, enabled, that runs once at a time that has passed at `now`, which would never run.
pub(crate) fn future_once(task: &ScheduledTask, now: u64) -> Result<(), String> {
    match task.schedule {
        Schedule::Once { run_at } if task.enabled && run_at <= now => {
            Err("The run time has passed. Pick a time in the future.".to_owned())
        }
        _ => Ok(()),
    }
}

/// A task's title: `title`, without the spaces around it, or else the first line of its prompt, cut short, or else
/// one that says what it is.
fn title_of(title: Option<&str>, prompt: &str) -> String {
    let given = title.map(str::trim).filter(|title| !title.is_empty());
    let first_line = || prompt.lines().map(str::trim).find(|line| !line.is_empty());
    match given.or_else(first_line) {
        Some(title) => title.chars().take(MADE_TITLE_LIMIT).collect::<String>().trim_end().to_owned(),
        None => "Scheduled task".to_owned(),
    }
}

/// Carries out the user's `act`. The error says, for the user, why it was not done.
pub(crate) async fn act(daemon: &Arc<Daemon>, act: ScheduleAct) -> Result<(), String> {
    let schedules = daemon.schedules();
    match act {
        ScheduleAct::Add { task } => add(daemon, user_task(daemon, task)?).await.map(drop),
        ScheduleAct::RunNow { task } => {
            let task = schedules.get(task).ok_or_else(|| no_such_task(task))?;
            run(daemon, task, Trigger::Manual).await.map(drop)
        }
        ScheduleAct::Enable { task, enabled } => enable(daemon, task, enabled).map(drop),
        ScheduleAct::Delete { task } => schedules.delete(task),
    }
}

/// Pauses the task `id`, or has it run at its times again from now. The error says, for the user, why not.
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

/// The task the user's `new` asks for, as T3 Code's form starts one: a new thread each run, with full access, on the
/// agent it names, or else that of its project's default model, or else the one the user last sent on, or else the
/// daemon's first; running on the project's default model where that is on the agent, and else on what the user last
/// sent on the agent.
fn user_task(daemon: &Daemon, new: NewSchedule) -> Result<Asked, String> {
    let agents = daemon.agents();
    let project = daemon.project(new.project).ok_or_else(|| no_such_project(new.project))?;
    let own = project.defaults.model.filter(|own| agents.contains(&own.agent));
    let agent = match new.agent {
        Some(agent) if !agents.contains(&agent) => return Err(format!("this daemon has no agent named \"{agent}\"")),
        Some(agent) => agent,
        None => (own.as_ref().map(|own| own.agent.clone()))
            .or_else(|| daemon.last_agent().filter(|last| agents.contains(last)))
            .or_else(|| agents.first().cloned())
            .ok_or("this daemon has no agents")?,
    };
    let started = match own.filter(|own| own.agent == agent) {
        Some(DefaultModel { model, options, .. }) => Selection { model: Some(model), options, ..Selection::default() },
        None => daemon.remembered().get(&agent).map(Remembered::selection).unwrap_or_default(),
    };
    let selection = daemon.chooses(&agent).then_some(Selection { mode: RuntimeMode::FullAccess, ..started });
    Ok(Asked {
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
