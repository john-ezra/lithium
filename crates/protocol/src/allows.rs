//! What can be done with a thread. The daemon refuses a request by these rules and clients offer an action by them, so
//! that the two cannot disagree: a client reads [`Thread::allows`], or for the list [`ThreadSummary::allows`], and
//! decides nothing of its own.

use crate::{
    Item, ItemId, ItemKind, ItemState, OrganizeAction, Thread, ThreadState, ThreadSummary, WORKFLOW_AGENT,
    since_cleared,
};
use serde::{Deserialize, Serialize};

/// A request a client may make of a thread, named for the [`crate::ClientMessage`] that makes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// A message, and with it a choice of model, effort, or mode.
    Send,
    /// Of the turn [`Thread::interrupting`] names.
    Interrupt,
    /// More than the turn: a delegated task, a pull request watch, or the project's setup.
    Stop,
    /// To one of [`Thread::rewind_points`].
    Rewind,
    /// From one of [`Thread::fork_replies`].
    Fork,
    SideChat,
    Archive,
    Unarchive,
    /// Or unpin.
    Pin,
    Settle,
    Unsettle,
    MarkUnread,
    /// Into another project, as turning a thread without one into a project does.
    ChangeProject,
    /// One of its pull requests, by a thread that is not a child's, settled, or archived.
    Watch,
    /// The run of a workflow that failed last, as [`crate::request::ResumeRun`] says.
    ResumeRun,
}

impl Action {
    /// Those [`ThreadSummary::allowed`] holds: what the list offers, which is told by no more of the thread than a
    /// thread set aside, as [`Thread::rest`] says, still holds.
    pub const LISTED: [Action; 7] = [
        Action::Archive,
        Action::Unarchive,
        Action::Pin,
        Action::Settle,
        Action::Unsettle,
        Action::MarkUnread,
        Action::ChangeProject,
    ];
}

impl OrganizeAction {
    /// What the daemon must allow to carry it out; nothing for a rename, which any thread takes.
    pub fn action(&self) -> Option<Action> {
        Some(match self {
            OrganizeAction::Rename(_) => return None,
            OrganizeAction::Pin | OrganizeAction::Unpin => Action::Pin,
            OrganizeAction::Settle => Action::Settle,
            OrganizeAction::Unsettle => Action::Unsettle,
            OrganizeAction::Archive => Action::Archive,
            OrganizeAction::Unarchive => Action::Unarchive,
        })
    }
}

/// Also refused while the daemon hands the thread's next message to its agent, before the thread says a turn runs.
pub const SETTLING_WHILE_RUNNING: &str = "it is still running. Stop it before settling.";
/// As [`SETTLING_WHILE_RUNNING`] is.
pub const ARCHIVING_WHILE_RUNNING: &str = "it is still running. Stop it before archiving.";
const ARCHIVED: &str = "it is archived: unarchive it first";
const SETTLING_WHILE_ASKING: &str = "it is waiting on an approval or question. Answer it before settling.";
const SETTLING_WITH_QUEUE: &str = "it has a queued message. Send it or remove it from the queue before settling.";
const ARCHIVING_WITH_TASKS: &str = "it has running delegated tasks. Wait for them or cancel them before archiving.";
const UNREAD: &str = "it is unread already";
const MARKING_WHILE_RUNNING: &str = "it is still running";
const MOVING_WHILE_RUNNING: &str = "it still has work in progress. Finish or stop it first.";

impl Thread {
    pub fn allows(&self, action: Action) -> bool {
        self.refuses(action).is_none()
    }

    /// Why the daemon would not do it now, in words for the user; `None` where it would.
    pub fn refuses(&self, action: Action) -> Option<&'static str> {
        let native = self.delegated_from.as_ref().is_some_and(|from| from.native);
        let (archived, settled) = (self.place.archived.is_some(), self.place.settled.is_some());
        // A message's turn runs from when the message is to be handed to the agent, before the thread says it does.
        let works = self.running_turn.is_some() || !self.waiting.is_empty();
        let refusal = match action {
            Action::Send if native => "This subagent runs on its own and takes no messages.",
            Action::Fork | Action::SideChat if native => {
                "a subagent's conversation is its provider's own, and cannot be forked"
            }
            Action::Fork | Action::SideChat if self.agent == WORKFLOW_AGENT => {
                "what is sent in a workflow's thread runs the workflow, so it has no fork or side chat"
            }
            Action::Interrupt | Action::Stop | Action::Rewind if native => "This subagent runs as its provider has it.",
            Action::Send if archived => "this thread is archived, and takes no message until it is unarchived",
            Action::Interrupt if self.interrupting().is_none() => "No turn runs.",
            Action::Stop if !self.stops_beyond_the_turn() => "Nothing runs but the turn.",
            Action::Rewind if !self.rewinds => {
                "This provider does not support reverting conversation history. Start a new thread instead."
            }
            Action::Rewind if self.running_turn.is_some() || self.next_waiting().is_some() => {
                "Interrupt the current turn before reverting checkpoints."
            }
            Action::Rewind if self.rewind_points().next().is_none() => {
                "No message of yours opened a turn in this session."
            }
            Action::Fork if self.fork_replies().next().is_none() => "no reply of the agent's has ended its turn",
            Action::SideChat if self.side_chat_of().is_some() => "a side chat cannot start a side chat of its own",
            Action::Archive if archived => "it is archived already",
            Action::Unarchive if !archived => "it is not archived",
            Action::Pin | Action::Settle | Action::Unsettle if archived => ARCHIVED,
            Action::Settle if self.state() == ThreadState::Asking => SETTLING_WHILE_ASKING,
            Action::Settle if self.running_turn.is_some() => SETTLING_WHILE_RUNNING,
            Action::Settle if !self.waiting.is_empty() => SETTLING_WITH_QUEUE,
            Action::Archive if works => ARCHIVING_WHILE_RUNNING,
            Action::Archive if self.tasks_running() > 0 => ARCHIVING_WITH_TASKS,
            Action::MarkUnread if self.ended.is_none() => "none of its turns has ended",
            // Marked or not while it runs, it shows as unread once it settles.
            Action::MarkUnread if !matches!(self.state(), ThreadState::Idle | ThreadState::Failed) => {
                MARKING_WHILE_RUNNING
            }
            Action::MarkUnread if self.seen != self.ended => UNREAD,
            Action::ChangeProject if works => MOVING_WHILE_RUNNING,
            Action::Watch if self.delegated_from.is_some() => "A child thread does not watch pull requests.",
            Action::Watch if settled || archived => {
                "This thread is settled or archived, so it cannot watch pull requests."
            }
            Action::ResumeRun if archived => "This thread is archived. Unarchive it first",
            Action::ResumeRun if self.running_turn.is_some() || self.next_waiting().is_some() => {
                "A run is under way here"
            }
            Action::ResumeRun if !self.ended_in_a_failed_run() => {
                "Only a workflow's last run can be resumed, and only if it failed"
            }
            _ => return None,
        };
        Some(refusal)
    }

    /// A turn that failed before its workflow began, as where the project no longer has it, shows no steps.
    fn ended_in_a_failed_run(&self) -> bool {
        let failed = self.items.last().is_some_and(|last| last.kind == ItemKind::Failure);
        let turn = self.items.iter().rev().take_while(|item| Some(item.id) != self.ended);
        self.agent == WORKFLOW_AGENT && failed && turn.into_iter().any(|item| item.kind == ItemKind::Todos)
    }

    /// The turn an interrupt names: the one that runs, or the one the next message is about to open.
    pub fn interrupting(&self) -> Option<ItemId> {
        self.running_turn.or(self.next_waiting().map(|message| message.id))
    }

    /// A subagent's task is its provider's to stop, and so no stop's.
    fn stops_beyond_the_turn(&self) -> bool {
        let tasks = self.tasks.iter().any(|task| !task.is_native() && task.ended.is_none());
        let setup = self.items.iter().rev().any(|item| item.kind == ItemKind::Setup && item.state == ItemState::Open);
        tasks || self.watched().next().is_some() || setup
    }

    /// The user's messages that opened a turn of the agent's conversation, oldest first: not the daemon's word of ended
    /// tasks or of a question one asked, nor a child thread's task from its parent, going back to which would leave the
    /// parent's task with nothing to do, nor one from before the conversation last started afresh or went on with
    /// another agent, which the thread's agent does not have.
    pub fn rewind_points(&self) -> impl Iterator<Item = &Item> {
        let task = self.parent_task();
        let of_a_task = move |id| self.woken_by(id).next().is_some() || self.asked_by(id).is_some();
        let users =
            move |item: &&Item| item.kind == ItemKind::UserMessage && Some(item.id) != task && !of_a_task(item.id);
        let switched = match &self.switching {
            Some(_) => self.items.len(),
            None => self.items.iter().rposition(|item| item.kind == ItemKind::Switched).map_or(0, |at| at + 1),
        };
        let held = since_cleared(&self.items[switched..]);
        held.iter().filter(users).filter(|item| self.turns.contains(&item.id))
    }

    /// The agent's replies whose turns have ended, those the thread was forked with among them, oldest first.
    pub fn fork_replies(&self) -> impl Iterator<Item = &Item> {
        let running = self.running_turn.and_then(|turn| self.items.iter().position(|item| item.id == turn));
        let ended = &self.items[..running.unwrap_or(self.items.len())];
        let reply = |item: &&Item| {
            item.kind == ItemKind::AssistantText && item.state == ItemState::Complete && !item.text.trim().is_empty()
        };
        ended.iter().filter(reply)
    }

    /// As [`ThreadSummary::allowed`] holds them.
    pub fn listed_allows(&self) -> Vec<Action> {
        Action::LISTED.into_iter().filter(|action| self.allows(*action)).collect()
    }
}

impl ThreadSummary {
    /// As [`Thread::allows`] says, for the actions [`Action::LISTED`] names; no other.
    pub fn allows(&self, action: Action) -> bool {
        self.allowed.contains(&action)
    }

    /// Why the thread does not allow it, as [`Thread::refuses`] says of the thread itself. The list is told what is
    /// allowed and not why, so this names the one reason left by what else it is told. `None` where it is allowed, or
    /// where the list is told too little to say.
    pub fn refuses(&self, action: Action) -> Option<&'static str> {
        if self.allows(action) {
            return None;
        }
        Some(match action {
            Action::Pin | Action::Settle | Action::Unsettle if self.place.archived.is_some() => ARCHIVED,
            Action::Settle if self.state == ThreadState::Asking => SETTLING_WHILE_ASKING,
            Action::Settle if matches!(self.state, ThreadState::Idle | ThreadState::Failed) => SETTLING_WITH_QUEUE,
            Action::Settle => SETTLING_WHILE_RUNNING,
            Action::Archive if self.tasks_running > 0 && self.state != ThreadState::Working => ARCHIVING_WITH_TASKS,
            Action::Archive => ARCHIVING_WHILE_RUNNING,
            Action::MarkUnread if self.unseen => UNREAD,
            Action::MarkUnread if !matches!(self.state, ThreadState::Idle | ThreadState::Failed) => {
                MARKING_WHILE_RUNNING
            }
            Action::ChangeProject => MOVING_WHILE_RUNNING,
            _ => return None,
        })
    }
}
