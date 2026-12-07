//! What changed of the copy the library holds, which an app reads again. A notice names what changed and carries none
//! of it.

#[cfg(doc)]
use crate::daemons::Daemons;
use crate::machine::{FolderAt, Machine, ProjectAt, ThreadAt};
use lithium_protocol::{ItemId, SendId, ThreadEvent};

/// Of the copy, by the part that changed.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// A thread followed, whose copy already holds the change.
    Thread { at: ThreadAt, change: ThreadChange },
    /// The machine's daemon listed its threads and projects anew, in place of all that was held of them.
    List(Machine),
    /// The thread's summary was listed or replaced, or the thread left the list.
    Summary(ThreadAt),
    /// The project was listed or replaced, or it left the list.
    Project(ProjectAt),
    /// What the machine's daemon has on disk and does not list.
    NotLoaded(Machine),
    /// Which of the machine's projects are of one repository, as its daemon said.
    Grouping(Machine),
    /// The new thread last started was made, and is held and followed, with its first message handed to it.
    Started(ThreadAt),
    /// The daemon would not make the new thread last started, for [`Daemons::start_refused`], and its first message
    /// is back in the new thread's box.
    NotStarted,
    /// A thread followed when the link dropped that the daemon did not open again, for [`Daemons::not_reopened`].
    NotReopened(ThreadAt),
    /// The daemon did not stop the thread's task, for [`Daemons::not_stopped`].
    NotStopped { at: ThreadAt, task: u32 },
    /// The daemon did not keep the message sent with `send_id`, which is back in the thread's box, for
    /// [`Daemons::not_kept`].
    NotKept { at: ThreadAt, send_id: SendId },
    /// The daemon did not edit or remove the message waiting, for [`Daemons::not_changed`]. An edit not made is back in
    /// the thread's box.
    NotChanged { at: ThreadAt, item: ItemId },
    /// The daemon no longer has the thread, which was deleted or lost. Its copy is held until the app lets it go.
    Gone(ThreadAt),
    /// How this machine's daemon may be reached by the group, as [`Daemons::reachability`] reads.
    Reachability,
    /// The machine left the group. Its link was dropped, as the [`Daemons::notice`] before told, and is not dialed again;
    /// it is known, by its name too, until [`Daemons::forget`].
    Went(Machine),
    /// This machine's daemon listed the group of machines again, as [`Daemons::machines_listed`] reads.
    Group,
    /// The machine's scheduled tasks or its time zone, as its daemon last told them.
    Schedules(Machine),
    /// What the machine's daemon offers: its agents, accounts, the choices it remembers, what a new thread starts on,
    /// and its writer. Its scratch folder is told apart.
    Offers(Machine),
    /// The folder the machine's daemon keeps threads without a project in, or that it keeps none.
    Scratch(Machine),
    /// The daemon listed the agent's models. Told each time it lists them, whether or not the list differs, as a view
    /// that asked waits for the listing.
    Models { machine: Machine, agent: String },
    /// The daemon listed the agent's commands and skills in the folder. Told each time it lists them, whether or not
    /// the list differs, as a view that asked waits for the listing.
    Commands { at: FolderAt, agent: String },
    /// Where the folder's Git checkout stands, or the branch it is switching to, or that it no longer is.
    Head(FolderAt),
    /// The branches the folder's repository lists, or why it lists none.
    Branches(FolderAt),
}

/// What changed of a thread followed, by the parts an app draws apart from the rest of it. Each is a few numbers, as
/// one comes with every piece of a streamed reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadChange {
    /// What an item already in the thread holds: its text, attachments, input, todos, or end.
    Item(ItemId),
    /// The item's request was answered, or one of its questions replied to: as [`ThreadChange::Item`], and the words
    /// are the request's answer or the questions' last reply.
    Answered(ItemId),
    /// How far along the task with this id is, its end, or what it runs on.
    Task(u32),
    /// What the thread's setup printed.
    Setup,
    /// The thread went back to before this message, and what came after it is gone.
    Rewound(ItemId),
    /// The Linear issues it links.
    Issues,
    /// What the daemon last read of the pull request with this number, among those the thread links.
    PullRequestSynced(u64),
    /// The watch on the pull request with this number, which the thread links: begun, brought up to date, or ended.
    PullRequestWatched(u64),
    /// The pull request found on the thread's branch, or that none is, as the daemon last read it. The same pull
    /// request may also be among those the thread links, whose copy is read apart from this one.
    BranchPullRequest,
    /// Held and followed anew, as it was opened, forked, or begun as a side chat.
    Held,
    /// The daemon's whole copy replaced the one held.
    Whole,
    /// Followed again as the conversation it was, after the link dropped, its copy the daemon's.
    Reopened,
    /// Anything else, which an app reads from the whole thread: items and tasks begun, its turn, the messages waiting,
    /// its title, place, and settings, the pull requests it links, and the rest.
    Other,
}

impl ThreadChange {
    pub(crate) fn of(event: &ThreadEvent) -> Self {
        match event {
            ThreadEvent::TextAppended { item, .. }
            | ThreadEvent::AttachmentAdded { item, .. }
            | ThreadEvent::InputGiven { item, .. }
            | ThreadEvent::TodosChanged { item, .. }
            | ThreadEvent::ItemCompleted { item, .. }
            | ThreadEvent::ItemFailed { item, .. } => Self::Item(*item),
            ThreadEvent::Answered { item, .. } | ThreadEvent::Replied { item, .. } => Self::Answered(*item),
            ThreadEvent::TaskEnded { task, .. }
            | ThreadEvent::TaskProgressed { task, .. }
            | ThreadEvent::TaskSelected { task, .. } => Self::Task(*task),
            ThreadEvent::SetupPrinted { .. } => Self::Setup,
            ThreadEvent::Rewound { message } => Self::Rewound(*message),
            ThreadEvent::IssueLinked { .. } | ThreadEvent::IssueUnlinked { .. } => Self::Issues,
            ThreadEvent::PullRequestSynced { number, .. } => Self::PullRequestSynced(*number),
            ThreadEvent::PullRequestWatched { number, .. } => Self::PullRequestWatched(*number),
            ThreadEvent::PullRequestFound { .. } => Self::BranchPullRequest,
            ThreadEvent::MessageWaiting { .. }
            | ThreadEvent::TurnStarted { .. }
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
            | ThreadEvent::Woke { .. }
            | ThreadEvent::TurnCompleted { .. }
            | ThreadEvent::ItemStarted { .. }
            | ThreadEvent::Asked { .. }
            | ThreadEvent::Questioned { .. }
            | ThreadEvent::HeadChanged { .. }
            | ThreadEvent::Terminal { .. }
            | ThreadEvent::SettingsChanged { .. }
            | ThreadEvent::LimitsChanged { .. }
            | ThreadEvent::ContextChanged { .. }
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
