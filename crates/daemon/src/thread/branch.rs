//! Naming the branch of a thread's worktree from its first message, which keeps the waiting messages from the agent
//! until the naming has ended, so that the agent starts on the branch named for it.

use super::Thread;
use super::log::Log;
use lithium_protocol::{Attachment, ItemKind, ThreadEvent};
use tokio::sync::oneshot;

pub(crate) struct FirstMessage {
    pub agent: String,
    pub text: String,
    pub attachments: Vec<Attachment>,
}

#[derive(Default)]
pub(super) struct BranchState {
    first: Option<oneshot::Sender<FirstMessage>>,
    /// Keeps the waiting messages from the agent while the branch is named, held or not.
    naming: bool,
    /// Opens the next turn the agent takes up.
    notice: Option<String>,
}

impl BranchState {
    pub(super) fn holds_messages(&self) -> bool {
        self.naming
    }

    pub(super) fn wants_first(&self) -> bool {
        self.first.is_some()
    }

    /// Given the first message once the thread's file has it.
    pub(super) fn give_first(&mut self, first: FirstMessage) {
        if let Some(naming) = self.first.take() {
            self.naming = naming.send(first).is_ok();
        }
    }

    /// For a turn taking its message up.
    pub(super) fn tell_notice(&mut self, log: &mut Log) {
        if let Some(text) = self.notice.take() {
            let item = log.next_id();
            log.publish(ThreadEvent::ItemStarted { item, kind: ItemKind::Notice, text, at: None });
            log.publish(ThreadEvent::ItemCompleted { item, at: None });
        }
    }
}

/// The thread as the naming of its branch reaches it.
pub(crate) struct Branch<'a>(pub(super) &'a Thread);

impl Branch<'_> {
    /// So that the agent starts on the branch the thread's worktree is named for it.
    pub(crate) fn name_from(&self, naming: oneshot::Sender<FirstMessage>) {
        self.0.record.peek().branch.first = Some(naming);
    }

    /// The naming has ended, and `notice` opens the next turn.
    pub(crate) fn named(&self, notice: Option<String>) {
        let mut state = self.0.record.peek();
        (state.branch.naming, state.branch.notice) = (false, notice);
        drop(state);
        self.0.wake_answering();
    }
}
