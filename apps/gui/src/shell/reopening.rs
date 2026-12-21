//! The shell's part in replacing the app after an update ([`crate::reopen`]): it hears that this machine's daemon
//! runs a newer Lithium, or Settings asks, waits for what the user has begun, says what is left for the new app, and
//! opens the page the app before this one was on, as the terminal interface does. What that app had typed, the client
//! took up as it started.

use super::Shell;
use crate::daemons::Daemons;
use crate::feature::{Heard, SaidIn, Word};
use crate::keys::{DialogKind, Owner};
use crate::reopen::{self, PROGRAM};
use crate::shown::Showing;
use gpui::{Context, Window};
use lithium_client::daemons::Page;
use lithium_client::link::Outage;
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::reopen::{Left, NotReplaced, not_opened};
use std::path::PathBuf;
use std::time::Duration;

/// How often the app looks again whether what the user has begun is done, while it waits to be replaced.
const AGAIN: Duration = Duration::from_millis(500);

impl Shell {
    /// Heard as the link moves: where this machine's daemon now runs a newer Lithium, the app is to be replaced.
    pub(super) fn reopen_if_newer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let newer = Daemons::global(cx).down(Machine::HERE).is_some_and(|down| down.outage == Outage::Newer);
        if newer && reopen::due(cx) {
            self.reopen_when_free(window, cx);
        }
    }

    /// Asked by Settings, once this machine is updated or by hand.
    pub(super) fn reopen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if reopen::asked(cx) {
            self.reopen_when_free(window, cx);
        }
    }

    /// Once nothing the user has begun would be cut short: no dialog but Settings showing its updates, no confirmation,
    /// no question in the projects column, and nothing typed that the file the app leaves cannot carry.
    fn reopen_when_free(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !reopen::is_due(cx) {
            return;
        }
        let dialog = self.dialog.and_then(|kind| self.dialog_view(kind));
        let covered = self.dialog.is_some() && !dialog.is_some_and(|dialog| dialog.lets_reopen(cx));
        if covered || self.confirming.is_some() || self.list_asks(cx) || self.holds_input(cx) {
            cx.spawn_in(window, async move |shell, cx| {
                cx.background_executor().timer(AGAIN).await;
                shell.update_in(cx, |shell, window, cx| shell.reopen_when_free(window, cx))
            })
            .detach();
            return;
        }
        let finding = reopen::look(cx);
        cx.spawn_in(window, async move |shell, cx| {
            let found = finding.await;
            shell.update_in(cx, |shell, window, cx| shell.found(found, window, cx))
        })
        .detach();
    }

    fn found(&mut self, found: Result<PathBuf, String>, window: &mut Window, cx: &mut Context<Self>) {
        let Err(why) = found.and_then(|program| reopen::replace(program, &self.left(cx), cx)) else { return };
        let not = NotReplaced::new(PROGRAM, &why, Daemons::global(cx).down(Machine::HERE).as_ref());
        reopen::failed(not.give_up.is_some(), cx);
        if let Some(reason) = not.give_up.clone() {
            Daemons::give_up(reason, cx);
        }
        if self.dialog == Some(DialogKind::Settings) {
            self.tell_all(Heard::Word(&Word::Say(SaidIn::Settings, not.said)), window, cx);
        } else if not.page_says(Showing::global(cx).machine()) {
            self.showing(|showing| showing.note(not.said), window, cx);
        }
    }

    /// What the app leaves for the one that takes its place.
    fn left(&self, cx: &Context<Self>) -> Left {
        let daemons = Daemons::global(cx);
        let showing = Showing::global(cx);
        let settings = self.features.owning(Owner::Dialog(DialogKind::Settings));
        Left {
            version: lithium_client::VERSION.to_owned(),
            machine: daemons.snapshot().roster().paired_name(showing.machine()),
            thread: showing.page().thread().map(|at| at.id),
            explicit_draft: showing.asked(),
            notes: settings.map(|settings| settings.left_notes(cx)).unwrap_or_default(),
            typed: daemons.client().map(|client| client.typed()).unwrap_or_default(),
            file: None,
        }
    }

    /// Once the client has started, holding what the app before this one had typed, the page that app was on opens:
    /// its thread with its panes as they were kept, saying what that app left to say.
    pub(super) fn resume(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut left) = reopen::take_resumed(cx) else { return };
        let daemons = Daemons::global(cx);
        let machine = daemons.snapshot().roster().of_paired(left.machine.as_deref());
        let starts = daemons.snapshot().new_thread().starting;
        let mut said: Vec<String> = left.updated().into_iter().chain(std::mem::take(&mut left.notes)).collect();
        if let Some(file) = left.file.take()
            && let Err(error) = std::fs::remove_file(&file)
        {
            said.push(format!("Cannot remove {}: {error}", file.display()));
        }
        match (machine, left.thread) {
            (Some(machine), Some(thread)) => self.open_saying(ThreadAt::new(machine, thread), said, window, cx),
            (machine, thread) => {
                if thread.is_some() {
                    said.push(not_opened("its machine is no longer in this group"));
                }
                // A new thread that was starting starts again, and the page follows it once it has.
                if starts {
                    self.then_new = Some(false);
                }
                self.turn_to(Page::New(machine.unwrap_or(Machine::HERE)), None, left.explicit_draft, window, cx);
                self.showing(|showing| said.into_iter().for_each(|said| showing.note(said)), window, cx);
            }
        }
    }

    /// The thread the app before this one was on did not open, for the reason given: as the terminal interface does,
    /// the page opens on a new thread, saying why with what that app left to say.
    pub(super) fn not_resumed(&mut self, said: Vec<String>, why: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.turn_to(Page::New(Machine::HERE), None, false, window, cx);
        let said = said.into_iter().chain([not_opened(why)]);
        self.showing(|showing| said.for_each(|said| showing.note(said)), window, cx);
    }
}
