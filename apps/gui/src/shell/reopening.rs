//! The shell's part in replacing the app after an update ([`crate::reopen`]): it hears that this machine's daemon
//! runs a newer Lithium, waits for what the user has begun, says what is left for the new app, and takes up what the
//! app before this one left, as the terminal interface does.

use super::Shell;
use crate::daemons::Daemons;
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

    /// Once nothing the user has begun would be cut short: no dialog, no question and nothing typed that the file the
    /// app leaves cannot carry.
    fn reopen_when_free(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !reopen::is_due(cx) {
            return;
        }
        if self.dialog.is_some() || self.confirming.is_some() || self.holds_input(cx) {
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
        reopen::gave_up(cx);
        Daemons::give_up(not_taken_over(PROGRAM, &why), cx);
        // On this machine's page, what is said of its daemon says it.
        if Showing::global(cx).machine() != Machine::HERE {
            self.showing(|showing| showing.note(not_reopened(&why)), window, cx);
        }
    }

    /// What the app leaves for the one that takes its place.
    fn left(&self, cx: &Context<Self>) -> Left {
        let daemons = Daemons::global(cx);
        let showing = Showing::global(cx);
        Left {
            version: lithium_client::VERSION.to_owned(),
            machine: daemons.snapshot().roster().paired_name(showing.machine()),
            thread: showing.page().thread().map(|at| at.id),
            untaken: daemons.client().map(|client| client.untaken()).unwrap_or_default(),
            ..Left::default()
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
        daemons.client().expect("started, as read above").take_up(untaken);
        let machine = daemons.snapshot().roster().of_paired(left.machine.as_deref());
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
