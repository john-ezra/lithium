//! The shell's part in replacing the app after an update ([`crate::reopen`]): it hears that this machine's daemon
//! runs a newer Lithium, or Settings asks, waits for what the user has begun, says what is left for the new app, and
//! takes up what the app before this one left, as the terminal interface does.

use super::Shell;
use crate::daemons::Daemons;
use crate::feature::{Heard, SaidIn, Word};
use crate::keys::DialogKind;
use crate::reopen::{self, PROGRAM};
use crate::shown::Showing;
use gpui::{Context, Window};
use lithium_client::daemons::Page;
use lithium_client::link::Outage;
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::reopen::{Left, not_opened, not_reopened, not_taken_over};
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

    /// Asked by Settings, once this machine is updated or by hand: the new app is to say `notes`.
    pub(super) fn reopen(&mut self, notes: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        if reopen::asked(notes, cx) {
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
        let lost = Daemons::global(cx).down(Machine::HERE).is_some_and(|down| down.outage == Outage::Newer);
        reopen::failed(lost, cx);
        if lost {
            Daemons::give_up(not_taken_over(PROGRAM, &why), cx);
        }
        // Where its daemon is given up on, this machine's page says so already, in what it says of the daemon.
        let said = not_reopened(&why);
        if self.dialog == Some(DialogKind::Settings) {
            self.tell_all(Heard::Word(&Word::Say(SaidIn::Settings, said)), window, cx);
        } else if !lost || Showing::global(cx).machine() != Machine::HERE {
            self.showing(|showing| showing.note(said), window, cx);
        }
    }

    /// What the app leaves for the one that takes its place.
    fn left(&self, cx: &Context<Self>) -> Left {
        let daemons = Daemons::global(cx);
        let showing = Showing::global(cx);
        let roster = daemons.snapshot().roster();
        Left {
            version: lithium_client::VERSION.to_owned(),
            machine: roster.paired_name(showing.machine()),
            thread: showing.page().thread().map(|at| at.id),
            explicit_draft: showing.asked(),
            parked: Left::put_aside(&daemons.snapshot().new_thread().aside, &roster),
            notes: reopen::notes(cx),
            untaken: daemons.client().map(|client| client.untaken()).unwrap_or_default(),
            file: None,
        }
    }

    /// Once the client has started, what the app before this one left is taken up: what it had typed and no daemon
    /// took, and the page it was on, with its thread's panes as they were kept.
    pub(super) fn resume(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if Daemons::global(cx).client().is_none() {
            return;
        }
        let Some(mut left) = reopen::take_resumed(cx) else { return };
        let untaken = left.take_untaken();
        let starts = untaken.starts();
        let daemons = Daemons::global(cx);
        let client = daemons.client().expect("started, as read above");
        client.take_up(untaken);
        let roster = daemons.snapshot().roster();
        for parked in left.take_parked(&roster) {
            client.park(parked);
        }
        let machine = roster.of_paired(left.machine.as_deref());
        let mut said: Vec<String> = left.updated().into_iter().chain(std::mem::take(&mut left.notes)).collect();
        if let Some(file) = left.file.take()
            && let Err(error) = std::fs::remove_file(&file)
        {
            said.push(format!("Cannot remove {}: {error}", file.display()));
        }
        match (machine, left.thread) {
            (Some(machine), Some(thread)) => {
                let at = ThreadAt::new(machine, thread);
                let showing = cx.global_mut::<Showing>();
                said.into_iter().for_each(|said| showing.tell(at, said));
                self.open(at, None, window, cx);
            }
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
}
