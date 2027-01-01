use crate::{ProjectId, Selection, ThreadId};
use serde::{Deserialize, Serialize};

/// Unique within one daemon's state, and never given to another task there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ScheduleId(pub u64);

/// In milliseconds. An [`Schedule::Interval`] shorter than this waits this long.
pub const SHORTEST_INTERVAL: u64 = 60_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Schedule {
    /// Counted from the end of the run before, or from when it was saved.
    Interval { every_ms: u64 },
    /// `time_of_day` is `HH:MM` on the daemon machine's clock. In `weekdays` 0 is Sunday, and none means every day.
    FixedTime {
        time_of_day: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        weekdays: Vec<u8>,
    },
    /// Milliseconds since the Unix epoch.
    Once { run_at: u64 },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadMode {
    #[default]
    NewThread,
    /// A new thread for its first run, which the task is bound to from then.
    Continue,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    #[default]
    Never,
    Running,
    Succeeded,
    Failed,
}

/// Newest first. `time_zone` is the IANA name of the machine's time zone, which a task's time of day is in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleList {
    pub tasks: Vec<ScheduledTask>,
    pub time_zone: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledTask {
    pub id: ScheduleId,
    pub title: String,
    pub prompt: String,
    /// A paused task has no next run.
    pub enabled: bool,
    pub schedule: Schedule,
    pub project: ProjectId,
    #[serde(default)]
    pub thread_mode: ThreadMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadId>,
    #[serde(default)]
    pub worktree: bool,
    /// The daemon's name for the agent.
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<Selection>,
    /// Milliseconds since the Unix epoch.
    pub created_at: u64,
    pub updated_at: u64,
    /// Milliseconds since the Unix epoch; none for a task paused or spent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<u64>,
    /// Milliseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<u64>,
    #[serde(default)]
    pub last_run_status: RunStatus,
    /// In words for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_error: Option<String>,
    #[serde(default)]
    pub run_count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewSchedule {
    /// None for the first line of its prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub prompt: String,
    pub schedule: Schedule,
    pub project: ProjectId,
    #[serde(default)]
    pub worktree: bool,
    /// None for the daemon's first agent. [`crate::WORKFLOW_AGENT`] only for a daemon that offers
    /// [`crate::SCHEDULED_WORKFLOWS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Of that agent's, as a workflow's id is. None for what a new thread on the agent starts on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ScheduleAct {
    Add {
        task: NewSchedule,
    },
    /// Its schedule goes on as before.
    RunNow {
        task: ScheduleId,
    },
    Enable {
        task: ScheduleId,
        enabled: bool,
    },
    Delete {
        task: ScheduleId,
    },
}
