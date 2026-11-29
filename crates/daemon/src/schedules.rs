//! The daemon's scheduled tasks, as T3 Code's `ScheduledTaskService` keeps them: each a prompt sent at the times its
//! schedule says, kept in `schedules.json` in the state directory, which is written whole, beside itself and renamed
//! into place, at each change, as the tasks are few. A task left running by a daemon that stopped is taken, as the
//! daemon starts, to have failed, and its next run reckoned again.

mod acts;
mod run;
pub(crate) mod time;

pub(crate) use acts::{Asked, act, add, check, future_once, holds_worktrees};
pub(crate) use run::{Trigger, keep, run};

use crate::store::replace;
use lithium_protocol::{ProjectId, RunStatus, ScheduleId, ScheduledTask, SendId, ThreadId};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use tokio::sync::watch;

/// The version of the file's shape. A daemon refuses a file of another, which it would misread.
const VERSION: u32 = 1;

/// Why a run of a task left running by a daemon that stopped ended.
const INTERRUPTED: &str = "Run was interrupted by a daemon restart.";

/// The tasks, held as the file holds them, what is told of each change to them, and the tasks running now.
pub(crate) struct Schedules {
    path: PathBuf,
    held: Mutex<Held>,
    changed: watch::Sender<()>,
    running: Mutex<HashSet<ScheduleId>>,
}

/// What the file holds.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Held {
    version: u32,
    /// The id the next task takes, above every task's there has been.
    next: u64,
    /// In increasing order of id.
    tasks: Vec<Kept>,
}

/// A task, with what the daemon keeps of it that no client is shown.
#[derive(Clone, Serialize, Deserialize)]
struct Kept {
    #[serde(flatten)]
    task: ScheduledTask,
    /// What the agent that made it named the call by, so that the call made again makes no second task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    request: Option<String>,
    /// What its last run's message was sent as, by which it is told whether that message still waits in its thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sent: Option<SendId>,
}

/// A task to make, as all of it but what the daemon gives it.
pub(crate) struct Draft {
    pub task: ScheduledTask,
    pub request: Option<String>,
}

/// A task held as running, which it is no longer once this is dropped.
pub(crate) struct Reserved<'a> {
    schedules: &'a Schedules,
    id: ScheduleId,
}

impl Drop for Reserved<'_> {
    fn drop(&mut self) {
        self.schedules.running().remove(&self.id);
    }
}

impl Schedules {
    /// The tasks kept at `path`, none if nothing is there. The error says why a file that is there cannot be read,
    /// which the daemon leaves as it is, since writing over it would lose every task it holds.
    pub(crate) fn open(path: PathBuf) -> io::Result<Self> {
        let held = match std::fs::read(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Held { version: VERSION, next: 1, ..Held::default() }
            }
            Err(error) => return Err(error),
            Ok(bytes) => {
                let unreadable = |why: String| {
                    io::Error::new(io::ErrorKind::InvalidData, format!("schedules.json cannot be read: {why}"))
                };
                let held: Held = serde_json::from_slice(&bytes).map_err(|error| unreadable(error.to_string()))?;
                if held.version != VERSION {
                    let why =
                        format!("it is of version {}, and this lithiumd reads only version {VERSION}", held.version);
                    return Err(unreadable(why));
                }
                held
            }
        };
        let schedules = Self { path, held: Mutex::new(held), changed: watch::channel(()).0, running: Mutex::default() };
        let now = time::now();
        let interrupted = |kept: &Kept| kept.task.last_run_status == RunStatus::Running;
        if schedules.lock().tasks.iter().any(interrupted) {
            let recovered = schedules.change(|held| {
                for kept in held.tasks.iter_mut().filter(|kept| interrupted(kept)) {
                    let task = &mut kept.task;
                    task.last_run_status = RunStatus::Failed;
                    task.last_run_error = Some(INTERRUPTED.to_owned());
                    task.next_run_at = time::next_after_run(task, now);
                    task.updated_at = now;
                    task.run_count += 1;
                }
                Ok(())
            });
            if let Err(error) = recovered {
                eprintln!("lithiumd: the scheduled tasks interrupted by a restart cannot be kept as failed: {error}");
            }
        }
        Ok(schedules)
    }

    /// Every task, the newest first.
    pub(crate) fn list(&self) -> Vec<ScheduledTask> {
        let mut tasks: Vec<ScheduledTask> = self.lock().tasks.iter().map(|kept| kept.task.clone()).collect();
        tasks.sort_by_key(|task| std::cmp::Reverse((task.created_at, task.id)));
        tasks
    }

    /// What changes as each change to the tasks is kept.
    pub(crate) fn follow(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    /// The task `id`, if there is one.
    pub(crate) fn get(&self, id: ScheduleId) -> Option<ScheduledTask> {
        self.lock().tasks.iter().find(|kept| kept.task.id == id).map(|kept| kept.task.clone())
    }

    /// The task made by the call named `request`, if there is one.
    pub(crate) fn made_by(&self, request: &str) -> Option<ScheduledTask> {
        let held = self.lock();
        held.tasks.iter().find(|kept| kept.request.as_deref() == Some(request)).map(|kept| kept.task.clone())
    }

    /// What the last run of the task `id` sent its message as, if it has sent one.
    pub(crate) fn sent(&self, id: ScheduleId) -> Option<SendId> {
        self.lock().tasks.iter().find(|kept| kept.task.id == id)?.sent
    }

    /// The tasks whose next run is due at `now`, and not running, in increasing order of id.
    pub(crate) fn due(&self, now: u64) -> Vec<ScheduledTask> {
        let held = self.lock();
        let due = |task: &&ScheduledTask| {
            task.enabled
                && task.last_run_status != RunStatus::Running
                && task.next_run_at.is_some_and(|next| next <= now)
        };
        held.tasks.iter().map(|kept| &kept.task).filter(due).cloned().collect()
    }

    /// When the next task to run is due, if one is.
    pub(crate) fn next_due(&self) -> Option<u64> {
        let held = self.lock();
        let waiting =
            held.tasks.iter().filter(|kept| kept.task.enabled && kept.task.last_run_status != RunStatus::Running);
        waiting.filter_map(|kept| kept.task.next_run_at).min()
    }

    /// Makes `draft` a task, given the next id, unless the call it names made one already, which it returns instead.
    pub(crate) fn add(&self, draft: Draft) -> Result<ScheduledTask, String> {
        self.change(|held| {
            if let Some(request) = &draft.request
                && let Some(made) = held.tasks.iter().find(|kept| kept.request.as_ref() == Some(request))
            {
                return Ok(made.task.clone());
            }
            let mut task = draft.task;
            task.id = ScheduleId(held.next);
            held.next += 1;
            held.tasks.push(Kept { task: task.clone(), request: draft.request, sent: None });
            Ok(task)
        })
    }

    /// Changes the task `id` as `change` does, and returns it as it is then. The error says, for the user, why it was
    /// not changed: there is no such task, or `change` refused, or the file could not keep it.
    pub(crate) fn update(
        &self,
        id: ScheduleId,
        change: impl FnOnce(&mut ScheduledTask) -> Result<(), String>,
    ) -> Result<ScheduledTask, String> {
        self.change(|held| {
            let kept = held.tasks.iter_mut().find(|kept| kept.task.id == id).ok_or_else(|| no_such_task(id))?;
            change(&mut kept.task)?;
            Ok(kept.task.clone())
        })
    }

    /// Removes the task `id`. The error says, for the user, why not.
    pub(crate) fn delete(&self, id: ScheduleId) -> Result<(), String> {
        self.change(|held| {
            let at = held.tasks.iter().position(|kept| kept.task.id == id).ok_or_else(|| no_such_task(id))?;
            held.tasks.remove(at);
            Ok(())
        })
    }

    /// Removes every task bound to `thread`, which has been deleted, as T3 Code deletes them with their thread.
    pub(crate) fn forget_thread(&self, thread: ThreadId) {
        if !self.lock().tasks.iter().any(|kept| kept.task.thread == Some(thread)) {
            return;
        }
        let forgotten = self.change(|held| {
            held.tasks.retain(|kept| kept.task.thread != Some(thread));
            Ok(())
        });
        if let Err(error) = forgotten {
            eprintln!("lithiumd: the scheduled tasks of a deleted thread cannot be removed: {error}");
        }
    }

    /// Has every task bound to one of `threads` start its threads in `project`, to which those threads moved, as T3
    /// Code moves a thread's tasks with it. The error says, for the user, why the file could not keep it.
    pub(crate) fn move_threads(&self, threads: &[ThreadId], project: ProjectId) -> Result<(), String> {
        let moves =
            |task: &ScheduledTask| task.project != project && task.thread.is_some_and(|of| threads.contains(&of));
        if !self.lock().tasks.iter().any(|kept| moves(&kept.task)) {
            return Ok(());
        }
        self.change(|held| {
            for kept in held.tasks.iter_mut().filter(|kept| moves(&kept.task)) {
                kept.task.project = project;
            }
            Ok(())
        })
    }

    /// Holds the task `id` as running, unless it is already.
    pub(crate) fn reserve(&self, id: ScheduleId) -> Option<Reserved<'_>> {
        self.running().insert(id).then(|| Reserved { schedules: self, id })
    }

    /// Changes the tasks as `change` does, keeps them in the file, and tells each follower, or changes nothing if
    /// `change` refuses or the file cannot keep them, and says why, in words for the user.
    fn change<T>(&self, change: impl FnOnce(&mut Held) -> Result<T, String>) -> Result<T, String> {
        let mut held = self.lock();
        let mut changed = held.clone();
        let outcome = change(&mut changed)?;
        self.write(&changed).map_err(|error| format!("the daemon cannot keep the scheduled tasks: {error}"))?;
        *held = changed;
        drop(held);
        self.changed.send_replace(());
        Ok(outcome)
    }

    /// Changes the kept task `id`, if there is one, as `change` does.
    fn change_kept(&self, id: ScheduleId, change: impl FnOnce(&mut Kept) -> bool) -> Result<bool, String> {
        self.change(|held| Ok(held.tasks.iter_mut().find(|kept| kept.task.id == id).is_some_and(change)))
    }

    /// Puts what `held` holds in the file, in place of what it held.
    fn write(&self, held: &Held) -> io::Result<()> {
        let mut bytes = serde_json::to_vec(held).map_err(io::Error::other)?;
        bytes.push(b'\n');
        replace(&self.path, &bytes)
    }

    fn lock(&self) -> MutexGuard<'_, Held> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.held.lock().expect("the scheduled tasks are consistent")
    }

    fn running(&self) -> MutexGuard<'_, HashSet<ScheduleId>> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.running.lock().expect("the running scheduled tasks are consistent")
    }
}

/// Why the daemon cannot act on the task `id`, which it does not have, in words for the user.
pub(crate) fn no_such_task(id: ScheduleId) -> String {
    format!("Scheduled task {} was not found.", id.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::TestDirectory;
    use std::sync::mpsc;
    use std::time::Duration;

    /// A task asked to run while it runs is refused, at once, and the run it is running keeps it reserved until it
    /// ends.
    #[test]
    fn a_task_reserved_again_while_it_runs_is_refused_and_stays_reserved() {
        let directory = TestDirectory::new();
        let schedules = Schedules::open(directory.beside("schedules.json")).unwrap();
        let (done, reserved) = mpsc::channel();
        std::thread::spawn(move || {
            let id = ScheduleId(1);
            let first = schedules.reserve(id);
            let again = [schedules.reserve(id).is_some(), schedules.reserve(id).is_some()];
            drop(first);
            done.send((again, schedules.reserve(id).is_some())).unwrap();
        });

        let reserved = reserved.recv_timeout(Duration::from_secs(10)).expect("reserving again does not hang");

        assert_eq!(reserved, ([false, false], true));
    }
}
