//! What changed of a thread's copy, kept with the copy as hints, so that a view drawing it again draws only what a
//! change touched.

use lithium_protocol::{ItemId, Thread, ThreadEvent};

/// What changed of a thread followed, by the parts an app draws apart from the rest of it. Each is a few numbers, as
/// one comes with every piece of a streamed reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadChange {
    /// What an item already in the thread holds: its text, attachments, input, todos, answer, or end.
    Item(ItemId),
    /// How far along the task with this id is, its end, or what it runs on.
    Task(u32),
    /// What the thread's setup printed.
    Setup,
    /// The thread went back to before this message, and what came after it is gone.
    Rewound(ItemId),
    /// Anything else, which an app reads from the whole thread: items and tasks begun, its turn, the messages waiting,
    /// its title, place, and settings, the issues and pull requests it links, and the rest.
    Other,
}

impl ThreadChange {
    pub(crate) fn of(event: &ThreadEvent, before: &Thread) -> Self {
        match event {
            ThreadEvent::LimitsChanged { limits } => {
                let was = before.limits.pool().and_then(|pool| pool.recovery);
                let now = limits.pool().and_then(|pool| pool.recovery);
                match now.or(was) {
                    Some(recovery) if was != now => Self::Item(recovery.failure),
                    _ => Self::Other,
                }
            }
            ThreadEvent::TextAppended { item, .. }
            | ThreadEvent::AttachmentAdded { item, .. }
            | ThreadEvent::InputGiven { item, .. }
            | ThreadEvent::TodosChanged { item, .. }
            | ThreadEvent::ItemCompleted { item, .. }
            | ThreadEvent::ItemFailed { item, .. }
            | ThreadEvent::Answered { item, .. }
            | ThreadEvent::Replied { item, .. } => Self::Item(*item),
            ThreadEvent::TaskEnded { task, .. }
            | ThreadEvent::TaskProgressed { task, .. }
            | ThreadEvent::TaskSelected { task, .. } => Self::Task(*task),
            ThreadEvent::SetupPrinted { .. } => Self::Setup,
            ThreadEvent::Rewound { message } => Self::Rewound(*message),
            ThreadEvent::IssueLinked { .. }
            | ThreadEvent::IssueUnlinked { .. }
            | ThreadEvent::PullRequestSynced { .. }
            | ThreadEvent::PullRequestWatched { .. }
            | ThreadEvent::PullRequestFound { .. }
            | ThreadEvent::MessageWaiting { .. }
            | ThreadEvent::TurnStarted { .. }
            | ThreadEvent::Steering { .. }
            | ThreadEvent::Steered { .. }
            | ThreadEvent::WaitingEdited { .. }
            | ThreadEvent::WaitingRemoved { .. }
            | ThreadEvent::WaitingMoved { .. }
            | ThreadEvent::Renamed { .. }
            | ThreadEvent::Titled { .. }
            | ThreadEvent::Titling { .. }
            | ThreadEvent::Pinned { .. }
            | ThreadEvent::Unpinned
            | ThreadEvent::Settled { .. }
            | ThreadEvent::Unsettled
            | ThreadEvent::Archived { .. }
            | ThreadEvent::Unarchived
            | ThreadEvent::ProjectChanged { .. }
            | ThreadEvent::FolderChanged { .. }
            | ThreadEvent::Woke { .. }
            | ThreadEvent::Cleared { .. }
            | ThreadEvent::Switched { .. }
            | ThreadEvent::TurnCompleted { .. }
            | ThreadEvent::ItemStarted { .. }
            | ThreadEvent::Asked { .. }
            | ThreadEvent::Questioned { .. }
            | ThreadEvent::PrivateRequest { .. }
            | ThreadEvent::HeadChanged { .. }
            | ThreadEvent::Terminal { .. }
            | ThreadEvent::SettingsChanged { .. }
            | ThreadEvent::ContextChanged { .. }
            | ThreadEvent::UsageChanged { .. }
            | ThreadEvent::GoalChanged { .. }
            | ThreadEvent::Starting { .. }
            | ThreadEvent::Commands { .. }
            | ThreadEvent::Selected { .. }
            | ThreadEvent::TaskStarted { .. }
            | ThreadEvent::TaskDelivered { .. }
            | ThreadEvent::WakeWaiting { .. }
            | ThreadEvent::Held { .. }
            | ThreadEvent::Released { .. }
            | ThreadEvent::Seen { .. }
            | ThreadEvent::PullRequestLinked { .. }
            | ThreadEvent::PullRequestUnlinked { .. } => Self::Other,
        }
    }
}
