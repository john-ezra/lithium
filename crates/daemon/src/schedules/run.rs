use super::acts::runs_no_workflow;
use super::{Schedules, time};
use crate::child;
use crate::daemon::{Daemon, Launch, LaunchFailure, no_such_thread};
use crate::projects::no_such_project;
use crate::setup::AskedBy;
use crate::thread::{SentMessage, Thread};
use lithium_protocol::{
    Item, ItemKind, NewWorktree, RunStatus, Schedule, ScheduleId, ScheduledTask, SendId, Thread as Snapshot, ThreadId,
    ThreadMode,
};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;

const TICK: Duration = Duration::from_secs(5);

const FOLLOWED_FOR: Duration = Duration::from_secs(24 * 60 * 60);

const MISSED: &str = "Missed a scheduled run because the daemon was not running at that time.";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Trigger {
    Scheduled,
    Manual,
}

pub(crate) struct TaskRun {
    pub task: ScheduledTask,
    pub thread: Option<ThreadId>,
}

pub(crate) async fn keep(daemon: Arc<Daemon>) {
    let mut changed = daemon.schedules().follow();
    loop {
        changed.borrow_and_update();
        let now = time::now();
        for task in daemon.schedules().due(now) {
            let due = task.next_run_at.unwrap_or(now);
            if time::missed(&task.schedule, due, now) {
                reschedule(daemon.schedules(), &task, now, Some(MISSED));
            } else {
                // A run that fails says so in its task.
                let _ = run(&daemon, task, Trigger::Scheduled).await;
            }
        }
        let until = daemon.schedules().next_due().map(|next| Duration::from_millis(next.saturating_sub(time::now())));
        tokio::select! {
            () = tokio::time::sleep(until.unwrap_or(TICK).min(TICK)) => {}
            _ = changed.changed() => {}
        }
    }
}

/// An error says why a run did not start; a run that started and failed is not an error.
pub(crate) async fn run(daemon: &Arc<Daemon>, task: ScheduledTask, trigger: Trigger) -> Result<TaskRun, String> {
    let schedules = daemon.schedules();
    let manual = trigger == Trigger::Manual;
    let Some(_reserved) = schedules.reserve(task.id) else {
        return match manual {
            true => Err("Schedule task is already running.".to_owned()),
            false => Ok(TaskRun { task, thread: None }),
        };
    };
    let started = time::now();
    let Some(active) = schedules.get(task.id) else {
        return match manual {
            true => Err("Schedule task not found.".to_owned()),
            false => Ok(TaskRun { task, thread: None }),
        };
    };
    if !manual && (!active.enabled || active.next_run_at.is_none_or(|next| next > started)) {
        return Ok(TaskRun { task: active, thread: None });
    }
    // A thread that stays busy would otherwise gather one copy of the prompt each time.
    if !manual && !matches!(active.schedule, Schedule::Once { .. }) && still_waits(daemon, &active) {
        reschedule(schedules, &active, started, None);
        return Ok(TaskRun { task: active, thread: None });
    }
    schedules.update(active.id, |task| {
        task.updated_at = started;
        task.last_run_at = Some(started);
        task.last_run_status = RunStatus::Running;
        task.last_run_error = None;
        Ok(())
    })?;
    let sent = SendId::new().map_err(|error| format!("the daemon cannot name the run's message: {error}"));
    let dispatched = match sent {
        Ok(sent) => dispatch(daemon, &active, sent).await.map(|thread| (thread, sent)),
        Err(error) => Err(error),
    };
    let completed = time::now();
    let mut recorded = None;
    let written = schedules.change_kept(active.id, |kept| {
        let task = &mut kept.task;
        // Only the run this one marked, not a task made since under the same id.
        if task.last_run_at != Some(started) || task.last_run_status != RunStatus::Running {
            return false;
        }
        let from = if matches!(task.schedule, Schedule::Once { .. }) { started } else { completed };
        task.updated_at = completed;
        task.next_run_at = time::next_run(task, from);
        task.run_count += 1;
        match &dispatched {
            Ok((thread, sent)) => {
                task.last_run_status = RunStatus::Succeeded;
                if task.thread_mode == ThreadMode::Continue && task.thread.is_none() {
                    task.thread = Some(*thread);
                }
                kept.sent = Some(*sent);
            }
            Err(error) => {
                task.last_run_status = RunStatus::Failed;
                task.last_run_error = Some(error.clone());
            }
        }
        recorded = Some(task.clone());
        true
    });
    let thread = dispatched.ok();
    if let (Ok(true), Some((thread, sent))) = (written, thread) {
        tokio::spawn(follow(daemon.clone(), active.id, started, thread, sent));
    }
    let task = recorded.or_else(|| schedules.get(active.id)).unwrap_or(active);
    Ok(TaskRun { task, thread: thread.map(|(thread, _)| thread) })
}

async fn dispatch(daemon: &Daemon, task: &ScheduledTask, sent: SendId) -> Result<ThreadId, String> {
    if let Some(id) = task.thread {
        let thread = daemon.thread(id).ok_or_else(|| no_such_thread(id))?;
        thread.send(SentMessage {
            text: task.prompt.clone(),
            send_id: sent,
            // Like a follow-up from the user, it inherits the thread's choice when its turn starts.
            agent: None,
            selection: None,
            steer: None,
            attachments: Vec::new(),
            unattended: true,
            scheduled_task: Some(task.title.clone()),
            values: None,
        })?;
        return Ok(id);
    }
    daemon.machines.standing().require_threads()?;
    let project = daemon.project(task.project).ok_or_else(|| no_such_project(task.project))?;
    if runs_no_workflow(daemon, task.project, &task.agent, task.selection.as_ref()) {
        return Err("This project no longer has the workflow this task runs. Delete the task, or ask an \
                    agent to have it run another."
            .to_owned());
    }
    let start = SendId::new().map_err(|error| format!("the daemon cannot name the run's thread: {error}"))?;
    let worktree = task.worktree.then(NewWorktree::default);
    let launch = Launch {
        start,
        agent: &task.agent,
        folder: &project.folder,
        worktree: worktree.as_ref(),
        message: Some((task.prompt.clone(), sent)),
        scheduled_task: Some(task.title.clone()),
        selection: task.selection.clone(),
        // An agent's task carries the modes of the thread that made it, and one the user made runs in full access,
        // without planning, so the task's own modes answer for both.
        asked_by: AskedBy::agent(&task.selection.clone().unwrap_or_default()),
    };
    match daemon.launch(launch).await {
        Ok(thread) => Ok(thread.id()),
        Err(LaunchFailure::Unstarted(why) | LaunchFailure::Unkept(_, why)) => Err(why),
    }
}

fn still_waits(daemon: &Daemon, task: &ScheduledTask) -> bool {
    let (Some(sent), Some(thread)) = (daemon.schedules().sent(task.id), task.thread.and_then(|id| daemon.thread(id)))
    else {
        return false;
    };
    thread.glance(|thread| thread.waiting.iter().any(|waiting| waiting.send_id == Some(sent))) == Some(true)
}

/// Unless the task has run or changed since.
fn reschedule(schedules: &Schedules, task: &ScheduledTask, now: u64, error: Option<&str>) {
    let rescheduled = schedules.change_kept(task.id, |kept| {
        let current = &mut kept.task;
        if current.next_run_at != task.next_run_at || current.last_run_at != task.last_run_at {
            return false;
        }
        current.next_run_at = time::next_run(current, now);
        current.updated_at = now;
        let unchanged =
            current.last_run_status == task.last_run_status && current.last_run_error == task.last_run_error;
        if let Some(error) = error.filter(|_| unchanged) {
            current.last_run_status = RunStatus::Failed;
            current.last_run_error = Some(error.to_owned());
        }
        true
    });
    if let Err(error) = rescheduled {
        eprintln!("lithiumd: a missed scheduled run cannot be put off: {error}");
    }
}

enum Outcome {
    Completed,
    Failed(&'static str),
    FailedWith(String),
}

/// A task that runs once, whose turn completed, is spent and removed; its thread stays.
async fn follow(daemon: Arc<Daemon>, id: ScheduleId, started: u64, thread: ThreadId, sent: SendId) {
    let Some(thread) = daemon.thread(thread) else { return };
    let Ok(Some(outcome)) = tokio::time::timeout(FOLLOWED_FOR, outcome(&thread, sent)).await else { return };
    let schedules = daemon.schedules();
    let this_run =
        |task: &ScheduledTask| task.last_run_at == Some(started) && task.last_run_status == RunStatus::Succeeded;
    let recorded = match outcome {
        Outcome::Completed => schedules.change(|held| {
            let spent = |task: &ScheduledTask| match task.schedule {
                Schedule::Once { run_at } => {
                    task.id == id && this_run(task) && task.next_run_at.is_none() && started >= run_at
                }
                _ => false,
            };
            held.tasks.retain(|kept| !spent(&kept.task));
            Ok(true)
        }),
        Outcome::Failed(error) => failed(schedules, id, this_run, error.to_owned()),
        Outcome::FailedWith(error) => failed(schedules, id, this_run, error),
    };
    if let Err(error) = recorded {
        eprintln!("lithiumd: how a scheduled run went cannot be kept: {error}");
    }
}

fn failed(
    schedules: &Schedules,
    id: ScheduleId,
    this_run: impl Fn(&ScheduledTask) -> bool,
    error: String,
) -> Result<bool, String> {
    schedules.change_kept(id, |kept| {
        if !this_run(&kept.task) {
            return false;
        }
        kept.task.last_run_status = RunStatus::Failed;
        kept.task.last_run_error = Some(error);
        true
    })
}

async fn outcome(thread: &Thread, sent: SendId) -> Option<Outcome> {
    'followed: loop {
        let (mut snapshot, mut events) = thread.subscribe()?;
        loop {
            if let Some(outcome) = ended(&snapshot, sent) {
                return Some(outcome);
            }
            match events.recv().await {
                Ok(event) => snapshot.apply(&event),
                Err(RecvError::Lagged(_)) => continue 'followed,
                Err(RecvError::Closed) => return None,
            }
        }
    }
}

/// A message neither waiting nor among the thread's items was taken out of those that wait, so cancelled.
fn ended(thread: &Snapshot, sent: SendId) -> Option<Outcome> {
    if thread.waiting.iter().any(|waiting| waiting.send_id == Some(sent)) {
        return None;
    }
    let is_sent = |item: &Item| item.kind == ItemKind::UserMessage && item.send_id == Some(sent);
    let Some(at) = thread.items.iter().position(is_sent) else {
        return Some(Outcome::Failed("The run was cancelled."));
    };
    let running = thread.running_turn.and_then(|turn| thread.items.iter().position(|item| item.id == turn));
    if running.is_some_and(|running| running <= at) {
        return None;
    }
    let opens = |item: &Item| matches!(item.kind, ItemKind::UserMessage | ItemKind::Wake);
    let after = &thread.items[at + 1..];
    let turn = &after[..after.iter().position(opens).unwrap_or(after.len())];
    // A switch to another provider right after the turn is no part of it.
    Some(match turn.iter().rfind(|item| item.kind != ItemKind::Switched) {
        Some(failure) if failure.kind == ItemKind::Failure => match child::holds_stderr(&failure.text) {
            true => Outcome::Failed("The run failed."),
            false => Outcome::FailedWith(failure.text.clone()),
        },
        Some(last) if last.kind == ItemKind::Interruption => Outcome::Failed("The run was stopped."),
        _ => Outcome::Completed,
    })
}
