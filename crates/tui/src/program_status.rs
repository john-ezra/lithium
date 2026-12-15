//! One record for this instance of Lithium. A host terminal may put it on the lock screen.
//! Nothing from a workspace, command, question or terminal is copied into the payload.

use lithium_client::daemons::Daemons;
use lithium_client::data::{ItemKind, ItemState, ThreadState};
use lithium_client::revision::Revision;
use opentui::native::{CapabilityFlags, ProgramKind, ProgramState, ProgramStatus};
use opentui::prelude::App;

#[derive(Default)]
pub struct Host {
    sent: Option<ProgramState>,
    observed: Option<Revision>,
}

impl Host {
    /// Capability detection finishes after startup. Check on the spinner clock so a late reply or a full
    /// output buffer never needs another agent event, and bursts produce at most one report per tick.
    pub fn refresh(&mut self, app: &App, daemons: &Daemons) {
        // An open question can change kind without changing the corresponding list row.
        let revision = daemons.revision();
        if self.observed == Some(revision)
            || !app.session().capabilities().is_ok_and(|c| c.flags.contains(CapabilityFlags::PROGRAM_STATUS))
        {
            return;
        }
        let state = overall(daemons);
        if self.sent != Some(state) {
            let name = if state == ProgramState::Clear { "" } else { "lithium" };
            if !app.set_program_status(ProgramStatus { state, app: name, ..Default::default() }) {
                return;
            }
            self.sent = Some(state);
        }
        self.observed = Some(revision);
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        use std::io::Write;
        // OpenTUI shuts its session down before releasing handlers. Its control API can no longer clear our record.
        if self.sent.is_some_and(|state| state != ProgramState::Clear) {
            let _ = std::io::stdout().write_all(b"\x1b]7501;state=clear\x1b\\");
        }
    }
}

fn overall(daemons: &Daemons) -> ProgramState {
    use ProgramState::*;
    let list = daemons.thread_list().read();
    let mut status = Idle;
    let mut input = None;
    let mut unknown = list.listed.is_empty();
    for (at, thread) in &list.threads {
        if thread.place.archived.is_some() {
            continue;
        }
        let busy = crate::list::runs(thread.state) || thread.commands_running > 0 || thread.tasks_running > 0;
        if !list.listed.contains(&at.machine) {
            unknown |= busy;
            continue;
        }
        if thread.state == ThreadState::Asking {
            let kind = daemons.thread(*at).filter(|_| daemons.follows(*at)).and_then(|live| {
                live.items.iter().rev().find(|item| item.state == ItemState::Open && item.kind.asks_the_user()).map(
                    |item| {
                        if item.kind == ItemKind::PermissionRequest {
                            ProgramKind::Permission
                        } else {
                            ProgramKind::Question
                        }
                    },
                )
            });
            if input.is_some_and(|before| before != kind) {
                return Blocked(None);
            }
            input = Some(kind);
        }
        status = match status {
            _ if busy => Working,
            Working => Working,
            _ if thread.unseen && thread.state == ThreadState::Failed => Error,
            Idle if thread.unseen => Done,
            same => same,
        };
    }
    if let Some(kind) = input {
        return Blocked(kind);
    }
    if unknown && status != Working { Clear } else { status }
}
