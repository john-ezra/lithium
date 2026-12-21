//! The conversation's commands about its thread, as the terminal's: stop it, copy a reference to it, mark it read or
//! unread, and settle it. What each asks and says is the library's, in
//! [`lithium_client::conversation::commands`].

use super::Conversation;
use crate::daemons::Daemons;
use crate::feature::{Ask, Word};
use crate::shown::Showing;
use gpui::{App, ClipboardItem, Context};
use lithium_client::conversation::commands::{self, ReadChange};
use lithium_client::machine::Machine;
use lithium_client::message_box::{self, Stopping};
use lithium_client::unsent::DraftOf;

impl Conversation {
    /// Whether the thread's daemon can be reached and the thread's copy is kept up to date, as the message box reads it.
    pub(super) fn reachable(&self, cx: &App) -> bool {
        let daemons = Daemons::global(cx);
        let snapshot = daemons.snapshot();
        let followed = snapshot.thread(self.at).is_some_and(|of| of.follows());
        daemons.client().is_some() && snapshot.up(self.at.machine) && followed
    }

    /// How Stop stops the thread: on the page, as the message box's button does, the whole thread or its turn, and not
    /// while a waiting message is being edited; in a pane beside it, its turn.
    pub(super) fn stopping(&self, cx: &App) -> Option<Stopping> {
        let thread = self.thread.as_ref()?;
        match Showing::global(cx).page().thread() == Some(self.at) {
            true => {
                let editing = Daemons::global(cx).snapshot().draft(DraftOf::Thread(self.at)).edit.is_some();
                message_box::stopping(thread, self.reachable(cx), editing)
            }
            false => message_box::interrupting(thread),
        }
    }

    pub(super) fn stop(&mut self, cx: &mut Context<Self>) {
        let (Some(stopping), Some(client)) = (self.stopping(cx), Daemons::global(cx).client()) else { return };
        match stopping {
            Stopping::Stop => _ = client.stop_thread(self.at),
            Stopping::Interrupt(turn) => _ = client.interrupt_turn(self.at, turn),
        }
    }

    pub(super) fn copy_reference(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.thread.clone() else { return };
        let snapshot = Daemons::global(cx).snapshot();
        let machine = match self.at.machine {
            Machine::HERE => snapshot.machines_listed().and_then(|group| group.local_name.clone()),
            machine => snapshot.machines().into_iter().find(|state| state.machine == machine).map(|state| state.name),
        };
        let (reference, copied) = commands::reference(&thread, machine.as_deref());
        cx.write_to_clipboard(ClipboardItem::new_string(reference));
        cx.emit(Ask::Note(copied.to_owned()));
    }

    pub(super) fn toggle_read(&mut self, cx: &mut Context<Self>) {
        let Some(change) = self.thread.as_deref().and_then(commands::read_change) else { return };
        let sent = Daemons::global(cx).client().map(|client| match change {
            ReadChange::Seen(turn) => client.mark_seen(self.at, turn),
            ReadChange::Unread => client.mark_unread(self.at),
        });
        if sent.is_none() {
            cx.emit(Ask::Note("Could not reach the daemon.".to_owned()));
        }
    }

    /// The projects list asks the daemon, as it does for its own rows, and tells of the answer.
    pub(super) fn settle(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = &self.thread else { return };
        cx.emit(Ask::Say(Word::Organize(self.at, commands::settle_change(&thread.place))));
    }
}
