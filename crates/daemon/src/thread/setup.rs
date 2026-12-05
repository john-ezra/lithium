//! The project's setup command as the thread runs it, from before it runs until it has ended, and the failure the next
//! message's turn is given when the agent waited for it and it failed.

use super::Thread;
use super::log::{Log, Shown};
use lithium_protocol::{Attachment, Input, ItemId, ItemKind, ItemState, ThreadEvent};
use tokio::sync::oneshot;

#[derive(Default)]
pub(super) struct SetupState {
    running: Option<SettingUp>,
    /// Given as the failure of the next message's turn.
    failed: Option<String>,
}

/// From before it runs until it has ended.
struct SettingUp {
    /// `None` until it runs.
    item: Option<ItemId>,
    /// Keeps the waiting messages from the agent, held or not.
    waits: bool,
    stop: Option<oneshot::Sender<()>>,
}

impl SetupState {
    pub(super) fn running(&self) -> bool {
        self.running.is_some()
    }

    /// Whether it keeps the waiting messages from the agent.
    pub(super) fn holds_messages(&self) -> bool {
        self.running.as_ref().is_some_and(|setup| setup.waits)
    }

    pub(super) fn take_failure(&mut self) -> Option<String> {
        self.failed.take()
    }

    /// A setup the daemon stopped during ends failed. Where no turn has opened since and a message waits, the agent
    /// was waiting for it, so it is left to run again first, as T3 Code prepares a run again that a restart cut short.
    pub(super) fn cut_short(&mut self, log: &mut Log, setting_up: bool) {
        let thread = log.thread();
        let open = thread.items.iter().position(|item| item.kind == ItemKind::Setup && item.state == ItemState::Open);
        let again = open.is_some_and(|at| {
            !thread.items[at..].iter().any(|item| thread.turns.contains(&item.id)) && thread.next_waiting().is_some()
        });
        if let Some(at) = open {
            let item = log.thread().items[at].id;
            let text = "The daemon stopped while the setup command ran.".to_owned();
            let attachment = Attachment::Inline { media_type: "text/plain".to_owned(), text };
            log.publish(ThreadEvent::AttachmentAdded { item, attachment });
            log.publish(ThreadEvent::ItemFailed { item, at: None });
        }
        if setting_up || again {
            self.running = Some(SettingUp { item: None, waits: true, stop: None });
        }
    }

    /// Dropping its stop tells the command that the thread is gone.
    pub(super) fn delete(&mut self) {
        self.running = None;
    }
}

/// The thread as the project's setup command reaches it.
pub(crate) struct Setup<'a>(pub(super) &'a Thread);

impl Setup<'_> {
    /// Opens the thread's [`ItemKind::Setup`]. `None` where the thread keeps nothing more, as once it is deleted; else
    /// the item, and what says the user stopped the command or, dropped, that the thread is gone.
    pub(crate) fn begin(
        &self,
        name: &str,
        command: Attachment,
        waits: bool,
    ) -> Option<(ItemId, oneshot::Receiver<()>)> {
        let begun = self.open(name, command, waits);
        if begun.is_some() {
            self.0.wake_answering();
        }
        begun
    }

    fn open(&self, name: &str, command: Attachment, waits: bool) -> Option<(ItemId, oneshot::Receiver<()>)> {
        let state = &mut *self.0.record.lock();
        state.log.live()?;
        let item = state.log.next_id();
        let started = ThreadEvent::ItemStarted { item, kind: ItemKind::Setup, text: name.to_owned(), at: None };
        if !state.log.publish(started) {
            return None;
        }
        state.log.publish(ThreadEvent::InputGiven { item, input: Input::Command { command } });
        let (stop, stopped) = oneshot::channel();
        state.setup.running = Some(SettingUp { item: Some(item), waits, stop: Some(stop) });
        Some((item, stopped))
    }

    /// `failed` says why in words for the user, as "exited with 1". Where the agent waited for a command that failed
    /// and the user did not stop it, the next message's turn fails without the agent, as T3 Code fails the run that
    /// waited, whether that message waits now or comes after, as a new thread's first does once the client hears the
    /// thread has started.
    pub(crate) fn end(&self, item: ItemId, attachments: Vec<Attachment>, failed: Option<&str>, stopped: bool) {
        {
            let state = &mut *self.0.record.lock();
            let Some(setup) = state.setup.running.take_if(|setup| setup.item == Some(item)) else { return };
            state.log.show(Shown::SetupPrinted(Vec::new()));
            for attachment in attachments {
                state.log.publish(ThreadEvent::AttachmentAdded { item, attachment });
            }
            let ended = match failed {
                Some(_) => ThreadEvent::ItemFailed { item, at: None },
                None => ThreadEvent::ItemCompleted { item, at: None },
            };
            state.log.publish(ended);
            if let Some(why) = failed.filter(|_| setup.waits && !stopped) {
                state.setup.failed = Some(format!(
                    "The setup command {why}, so this message was not given to the agent. Send it again to start the \
                     agent without the setup."
                ));
            }
        }
        self.0.wake_answering();
    }

    /// For a setup left to run again that will not, so that the agent is given its messages.
    pub(crate) fn release(&self) {
        let released = self.0.record.peek().setup.running.take_if(|setup| setup.item.is_none()).is_some();
        if released {
            self.0.wake_answering();
        }
    }

    pub(crate) fn printed(&self, lines: Vec<String>) {
        let mut state = self.0.record.peek();
        if state.setup.running.as_ref().is_some_and(|setup| setup.item.is_some()) {
            state.log.show(Shown::SetupPrinted(lines));
        }
    }

    /// Whether the daemon stopped as a setup the agent waited for ran, so that it runs again before the agent starts.
    pub(crate) fn pending(&self) -> bool {
        self.0.record.peek().setup.running.as_ref().is_some_and(|setup| setup.item.is_none())
    }

    pub(crate) fn stop(&self) {
        let mut state = self.0.record.peek();
        if let Some(stop) = state.setup.running.as_mut().and_then(|setup| setup.stop.take()) {
            let _ = stop.send(());
        }
    }
}
