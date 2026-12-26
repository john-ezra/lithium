//! A task left running by a daemon that stopped is taken, as the daemon starts, to have failed, and its next run
//! reckoned again.

mod acts;
mod run;
pub(crate) mod time;

pub(crate) use acts::{ScheduleRequest, act, add, check, future_once, holds_worktrees};
pub(crate) use run::{Trigger, keep, run};

use crate::store::replace;
use lithium_protocol::{ProjectId, RunStatus, ScheduleId, ScheduledTask, SendId, ThreadId};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use tokio::sync::watch;

/// A daemon refuses a file of another version, which it would misread.
const VERSION: u32 = 1;

const INTERRUPTED: &str = "Run was interrupted by a daemon restart.";

pub(crate) struct Schedules {
    path: PathBuf,
    held: Mutex<SchedulesFile>,
    /// Of the changes made while the daemon runs, each counted under `held` as it is made, so that a stream of the tasks
    /// numbers them alike on every connection.
    changed: watch::Sender<u64>,
    running: Mutex<HashSet<ScheduleId>>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct SchedulesFile {
    version: u32,
    /// Above every task's there has been.
    next: u64,
    /// In increasing order of id.
    tasks: Vec<StoredTask>,
}

/// With what the daemon keeps of it that no client is shown.
#[derive(Clone, Serialize, Deserialize)]
struct StoredTask {
    #[serde(flatten)]
    task: ScheduledTask,
    /// What the agent that made it named the call by, so that the call made again makes no second task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    request: Option<String>,
    /// What its last run's message was sent as, by which it is told whether that message still waits in its thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sent: Option<SendId>,
}

pub(crate) struct Draft {
    pub task: ScheduledTask,
    pub request: Option<String>,
}

/// Dropping it ends the hold.
pub(crate) struct Reservation<'a> {
    schedules: &'a Schedules,
    id: ScheduleId,
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        self.schedules.running().remove(&self.id);
    }
}

impl SchedulesFile {
    pub(crate) fn read(path: &Path) -> io::Result<Self> {
        match std::fs::read(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Ok(SchedulesFile { version: VERSION, next: 1, ..SchedulesFile::default() })
            }
            Err(error) => Err(error),
            Ok(bytes) => {
                let unreadable = |why: String| {
                    io::Error::new(io::ErrorKind::InvalidData, format!("schedules.json cannot be read: {why}"))
                };
                let held: SchedulesFile =
                    serde_json::from_slice(&bytes).map_err(|error| unreadable(error.to_string()))?;
                if held.version != VERSION {
                    let why =
                        format!("it is of version {}, and this lithiumd reads only version {VERSION}", held.version);
                    return Err(unreadable(why));
                }
                Ok(held)
            }
        }
    }
}

impl Schedules {
    /// A file that is there but cannot be read is left as it is, since writing over it would lose every task it holds.
    pub(crate) fn open(path: PathBuf) -> io::Result<Self> {
        let held = SchedulesFile::read(&path)?;
        let schedules = Self { path, held: Mutex::new(held), changed: watch::channel(0).0, running: Mutex::default() };
        let now = time::now();
        let interrupted = |kept: &StoredTask| kept.task.last_run_status == RunStatus::Running;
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

    pub(crate) fn enabled_threads(&self) -> HashSet<ThreadId> {
        self.lock().tasks.iter().filter(|kept| kept.task.enabled).filter_map(|kept| kept.task.thread).collect()
    }

    pub(crate) fn list(&self) -> Vec<ScheduledTask> {
        self.counted().1
    }

    /// Every task, and the count of changes they stand at.
    pub(crate) fn counted(&self) -> (u64, Vec<ScheduledTask>) {
        let held = self.lock();
        let mut tasks: Vec<ScheduledTask> = held.tasks.iter().map(|kept| kept.task.clone()).collect();
        let count = *self.changed.borrow();
        drop(held);
        tasks.sort_by_key(|task| std::cmp::Reverse((task.created_at, task.id)));
        (count, tasks)
    }

    /// Of the changes made so far.
    pub(crate) fn count(&self) -> u64 {
        *self.changed.borrow()
    }

    pub(crate) fn follow(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    pub(crate) fn get(&self, id: ScheduleId) -> Option<ScheduledTask> {
        self.lock().tasks.iter().find(|kept| kept.task.id == id).map(|kept| kept.task.clone())
    }

    pub(crate) fn made_by(&self, request: &str) -> Option<ScheduledTask> {
        let held = self.lock();
        held.tasks.iter().find(|kept| kept.request.as_deref() == Some(request)).map(|kept| kept.task.clone())
    }

    pub(crate) fn sent(&self, id: ScheduleId) -> Option<SendId> {
        self.lock().tasks.iter().find(|kept| kept.task.id == id)?.sent
    }

    /// In increasing order of id.
    pub(crate) fn due(&self, now: u64) -> Vec<ScheduledTask> {
        let held = self.lock();
        let due = |task: &&ScheduledTask| {
            task.enabled
                && task.last_run_status != RunStatus::Running
                && task.next_run_at.is_some_and(|next| next <= now)
        };
        held.tasks.iter().map(|kept| &kept.task).filter(due).cloned().collect()
    }

    pub(crate) fn next_due(&self) -> Option<u64> {
        let held = self.lock();
        let waiting =
            held.tasks.iter().filter(|kept| kept.task.enabled && kept.task.last_run_status != RunStatus::Running);
        waiting.filter_map(|kept| kept.task.next_run_at).min()
    }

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
            held.tasks.push(StoredTask { task: task.clone(), request: draft.request, sent: None });
            Ok(task)
        })
    }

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

    pub(crate) fn delete(&self, id: ScheduleId) -> Result<(), String> {
        self.change(|held| {
            let at = held.tasks.iter().position(|kept| kept.task.id == id).ok_or_else(|| no_such_task(id))?;
            held.tasks.remove(at);
            Ok(())
        })
    }

    /// The number of the change, where there was one.
    pub(crate) fn forget_thread(&self, thread: ThreadId) -> Option<u64> {
        if !self.lock().tasks.iter().any(|kept| kept.task.thread == Some(thread)) {
            return None;
        }
        let forgotten = self.change_counted(|held| {
            held.tasks.retain(|kept| kept.task.thread != Some(thread));
            Ok(())
        });
        forgotten
            .map(|((), count)| count)
            .inspect_err(|error| {
                eprintln!("lithiumd: the scheduled tasks of a deleted thread cannot be removed: {error}");
            })
            .ok()
    }

    /// The number of the change, where there was one.
    pub(crate) fn move_threads(&self, threads: &[ThreadId], project: ProjectId) -> Result<Option<u64>, String> {
        let moves =
            |task: &ScheduledTask| task.project != project && task.thread.is_some_and(|of| threads.contains(&of));
        if !self.lock().tasks.iter().any(|kept| moves(&kept.task)) {
            return Ok(None);
        }
        let moved = self.change_counted(|held| {
            for kept in held.tasks.iter_mut().filter(|kept| moves(&kept.task)) {
                kept.task.project = project;
            }
            Ok(())
        });
        moved.map(|((), count)| Some(count))
    }

    pub(crate) fn reserve(&self, id: ScheduleId) -> Option<Reservation<'_>> {
        self.running().insert(id).then(|| Reservation { schedules: self, id })
    }

    /// Where `change` refuses or the file cannot keep the tasks, nothing changes.
    fn change<T>(&self, change: impl FnOnce(&mut SchedulesFile) -> Result<T, String>) -> Result<T, String> {
        self.change_counted(change).map(|(outcome, _)| outcome)
    }

    /// With the change's number, counted under the lock it is made under.
    fn change_counted<T>(
        &self,
        change: impl FnOnce(&mut SchedulesFile) -> Result<T, String>,
    ) -> Result<(T, u64), String> {
        let mut held = self.lock();
        let mut changed = held.clone();
        let outcome = change(&mut changed)?;
        self.write(&changed).map_err(|error| format!("the daemon cannot keep the scheduled tasks: {error}"))?;
        *held = changed;
        let mut count = 0;
        self.changed.send_modify(|counted| {
            *counted += 1;
            count = *counted;
        });
        drop(held);
        Ok((outcome, count))
    }

    fn change_kept(&self, id: ScheduleId, change: impl FnOnce(&mut StoredTask) -> bool) -> Result<bool, String> {
        self.change(|held| Ok(held.tasks.iter_mut().find(|kept| kept.task.id == id).is_some_and(change)))
    }

    fn write(&self, held: &SchedulesFile) -> io::Result<()> {
        let mut bytes = serde_json::to_vec(held).map_err(io::Error::other)?;
        bytes.push(b'\n');
        replace(&self.path, &bytes)
    }

    fn lock(&self) -> MutexGuard<'_, SchedulesFile> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.held.lock().expect("the scheduled tasks are consistent")
    }

    fn running(&self) -> MutexGuard<'_, HashSet<ScheduleId>> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.running.lock().expect("the running scheduled tasks are consistent")
    }
}

pub(crate) fn no_such_task(id: ScheduleId) -> String {
    format!("Scheduled task {} was not found.", id.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::TestDirectory;
    use std::sync::mpsc;
    use std::time::Duration;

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
