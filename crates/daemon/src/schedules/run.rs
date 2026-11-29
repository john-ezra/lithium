//! Running scheduled tasks, as T3 Code's `runTask` and `runDueTasks` do: the daemon looks for tasks that are due
//! every few seconds, and sooner once one is, and runs them one at a time, each by sending its prompt to a new thread
//! or to the thread it is bound to; it then follows the turn that answers it, for a day at most, to say how it went.

use super::{Schedules, time};
use crate::child;
use crate::daemon::{Daemon, Launch, Unlaunched, no_such_thread};
use crate::projects::no_such_project;
use crate::thread::{Sent, Thread};
use lithium_protocol::{
    Item, ItemKind, NewWorktree, RunStatus, Schedule, ScheduleId, ScheduledTask, SendId, Thread as Snapshot, ThreadId,
    ThreadMode,
};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;

/// The longest the daemon waits before it looks for tasks that are due again.
const TICK: Duration = Duration::from_secs(5);

/// The longest the daemon follows a run's turn to say how it went.
const FOLLOWED_FOR: Duration = Duration::from_secs(24 * 60 * 60);

/// Why a fixed time's run was passed over.
const MISSED: &str = "Missed a scheduled run because the daemon was not running at that time.";

/// What started a run.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Trigger {
    /// Its schedule, as it came due.
    Scheduled,
    /// The user or an agent, now.
    Manual,
}

/// What a run came to: the task as it stands after it, and the thread its prompt was sent to, if it was sent.
pub(crate) struct Ran {
    pub task: ScheduledTask,
    pub thread: Option<ThreadId>,
}

/// Runs each task of `daemon`'s as it comes due, for as long as the future is polled.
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

/// Runs `task`, as `trigger` asks: a run its schedule started does nothing if the task has since been paused,
/// deleted, or put off, or is running, or, bound to a thread, if its last run's message still waits there. The error
/// says, for the user, why a run asked for now did not start; a run that started and failed is not one.
pub(crate) async fn run(daemon: &Arc<Daemon>, task: ScheduledTask, trigger: Trigger) -> Result<Ran, String> {
    let schedules = daemon.schedules();
    let manual = trigger == Trigger::Manual;
    let Some(_reserved) = schedules.reserve(task.id) else {
        return match manual {
            true => Err("Schedule task is already running.".to_owned()),
            false => Ok(Ran { task, thread: None }),
        };
    };
    let started = time::now();
    let Some(active) = schedules.get(task.id) else {
        return match manual {
            true => Err("Schedule task not found.".to_owned()),
            false => Ok(Ran { task, thread: None }),
        };
    };
    if !manual && (!active.enabled || active.next_run_at.is_none_or(|next| next > started)) {
        return Ok(Ran { task: active, thread: None });
    }
    // A thread that stays busy would otherwise gather one copy of the prompt each time.
    if !manual && !matches!(active.schedule, Schedule::Once { .. }) && still_waits(daemon, &active) {
        reschedule(schedules, &active, started, None);
        return Ok(Ran { task: active, thread: None });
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
    Ok(Ran { task, thread: thread.map(|(thread, _)| thread) })
}

/// Sends the prompt of `task` as `sent`: to the thread it is bound to, which runs on what it holds, or else to a new
/// thread, started on the task's agent and selection, as a start in its project's folder is, or in a new worktree
/// of it, so that a task of the threads without a project starts one more of them, in a folder of its own. Returns
/// the thread; the error says, for the user, why the prompt was not sent.
async fn dispatch(daemon: &Daemon, task: &ScheduledTask, sent: SendId) -> Result<ThreadId, String> {
    if let Some(id) = task.thread {
        let thread = daemon.thread(id).ok_or_else(|| no_such_thread(id))?;
        thread.send(Sent {
            text: task.prompt.clone(),
            send_id: sent,
            selection: None,
            steer: None,
            attachments: Vec::new(),
            unattended: true,
        })?;
        return Ok(id);
    }
    let project = daemon.project(task.project).ok_or_else(|| no_such_project(task.project))?;
    let start = SendId::new().map_err(|error| format!("the daemon cannot name the run's thread: {error}"))?;
    let worktree = task.worktree.then(NewWorktree::default);
    let launch = Launch {
        start,
        agent: &task.agent,
        folder: &project.folder,
        worktree: worktree.as_ref(),
        message: Some((task.prompt.clone(), sent)),
        selection: task.selection.clone(),
    };
    match daemon.launch(launch).await {
        Ok(thread) => Ok(thread.id()),
        Err(Unlaunched::Unstarted(why) | Unlaunched::Unkept(_, why)) => Err(why),
    }
}

/// Whether the message the last run of `task` sent still waits in the thread `task` is bound to.
fn still_waits(daemon: &Daemon, task: &ScheduledTask) -> bool {
    let (Some(sent), Some(thread)) = (daemon.schedules().sent(task.id), task.thread.and_then(|id| daemon.thread(id)))
    else {
        return false;
    };
    thread.subscribe().is_some_and(|(snapshot, _)| snapshot.waiting.iter().any(|waiting| waiting.send_id == Some(sent)))
}

/// Puts off the run of `task`, as it stood, that was due, to its next time after `now`, failed for `error` if one is
/// given, unless the task has run or changed since.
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

/// How the turn that answered a run's message ended.
enum Outcome {
    Completed,
    Failed(&'static str),
    FailedWith(String),
}

/// Follows the turn that answers the message `sent` in `thread`, which the run of the task `id` that began at
/// `started` sent, for a day at most, and says in the task how it went: a task that runs once, whose turn completed,
/// is spent, and removed; its thread stays.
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

/// Says the run of the task `id` that `this_run` tells failed, for `error`.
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

/// How the turn that answers the message `sent` in `thread` ended, once it has; none if the thread is deleted first.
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

/// How the turn that answers the message `sent` in `thread` ended, if it has: a message taken out of those that wait
/// was cancelled, and a turn that ended with a failure or the user's interruption failed.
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
    Some(match turn.last() {
        Some(failure) if failure.kind == ItemKind::Failure => match child::holds_stderr(&failure.text) {
            true => Outcome::Failed("The run failed."),
            false => Outcome::FailedWith(failure.text.clone()),
        },
        Some(last) if last.kind == ItemKind::Interruption => Outcome::Failed("The run was stopped."),
        _ => Outcome::Completed,
    })
}
