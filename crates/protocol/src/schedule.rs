//! Scheduled tasks: a prompt the daemon sends at a time the user or an agent set, once or again and again, in a new
//! thread each time or in the thread it is bound to, as T3 Code's scheduled tasks are.

use crate::{ProjectId, Selection, ThreadId};
use serde::{Deserialize, Serialize};

/// A scheduled task's number, which names it only within one daemon's state, and is never given to another there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ScheduleId(pub u64);

/// The shortest time an [`Schedule::Interval`] waits between runs, in milliseconds, whatever it says.
pub const SHORTEST_INTERVAL: u64 = 60_000;

/// When a task runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Schedule {
    /// Every `every_ms` milliseconds, counted from the end of the run before, or from when it was saved, and never
    /// sooner than [`SHORTEST_INTERVAL`].
    Interval { every_ms: u64 },
    /// At `time_of_day`, `HH:MM` on the daemon machine's clock, on each of `weekdays`, 0 being Sunday, or each day if
    /// none is given.
    FixedTime {
        time_of_day: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        weekdays: Vec<u8>,
    },
    /// Once, at `run_at`, in milliseconds since the Unix epoch.
    Once { run_at: u64 },
}

/// Where each run of a task sends its prompt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadMode {
    /// A new thread each run.
    #[default]
    NewThread,
    /// The thread the task is bound to, or a new one for its first run, which it is bound to from then.
    Continue,
}

/// How a task's last run went.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    /// It has not run.
    #[default]
    Never,
    Running,
    Succeeded,
    Failed,
}

/// A task the daemon runs at the times its schedule says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledTask {
    pub id: ScheduleId,
    pub title: String,
    /// What each run sends, as its message.
    pub prompt: String,
    /// Whether it runs at its times; a task paused has no next run.
    pub enabled: bool,
    pub schedule: Schedule,
    /// The project whose folder a run that starts a thread starts it in.
    pub project: ProjectId,
    #[serde(default)]
    pub thread_mode: ThreadMode,
    /// The thread each run sends its prompt to, for a task bound to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadId>,
    /// Whether a run that starts a thread starts it in a new worktree of the project's repository.
    #[serde(default)]
    pub worktree: bool,
    /// The name the daemon knows the agent by that a run that starts a thread starts it on.
    pub agent: String,
    /// What a thread a run starts runs on, for an agent that takes such a choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<Selection>,
    /// When it was made, and last changed, in milliseconds since the Unix epoch.
    pub created_at: u64,
    pub updated_at: u64,
    /// When it next runs, in milliseconds since the Unix epoch, or none, for a task paused or spent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<u64>,
    /// When its last run began, in milliseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<u64>,
    #[serde(default)]
    pub last_run_status: RunStatus,
    /// Why its last run failed, in words for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_error: Option<String>,
    /// How many times it has run.
    #[serde(default)]
    pub run_count: u64,
}

/// A task the user adds, which a new thread answers each run, starting in its project's folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewSchedule {
    /// Its title, or none for the first line of its prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub prompt: String,
    pub schedule: Schedule,
    pub project: ProjectId,
    /// Whether each run starts its thread in a new worktree of the project's repository.
    #[serde(default)]
    pub worktree: bool,
    /// The agent each run's thread starts on, or none for the daemon's first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

/// What the user asks of the daemon's scheduled tasks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ScheduleAct {
    Add {
        task: NewSchedule,
    },
    /// Runs the task now, whatever its schedule says, which goes on as before.
    RunNow {
        task: ScheduleId,
    },
    /// Pauses the task, or has it run at its times again.
    Enable {
        task: ScheduleId,
        enabled: bool,
    },
    Delete {
        task: ScheduleId,
    },
}
