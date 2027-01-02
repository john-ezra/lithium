//! Who may change a machine's access, and what the change costs.

use super::*;

impl<T: Copy + Eq> MachinesPage<T> {
    pub(super) fn access_blocked(&self) -> Option<&'static str> {
        let group = self.group.as_ref()?;
        if !joining(group) && self.reachable.as_ref().is_some_and(|here| !here.access.has_full_access()) {
            Some("Change access from a machine with full access to the group.")
        } else if self.shown_member().is_some_and(|member| member.off) {
            Some("Switch this machine on here before changing its access.")
        } else {
            None
        }
    }

    pub(super) fn can_set_access(&self) -> bool {
        self.reachable.is_some() && self.access_blocked().is_none()
    }

    pub(super) fn explain_access(&mut self) {
        self.said = self.access_blocked().map(|why| (why.to_owned(), true));
    }
}

/// Whether going from `held` to `to` opens the group to the machine or takes something from it, which is confirmed
/// first. Turning a work switch on does neither.
pub(super) fn costs(held: Option<MachineAccess>, to: MachineAccess) -> bool {
    match (held, to) {
        (Some(MachineAccess::Full(was)), MachineAccess::Full(now)) => {
            (was.run_threads && !now.run_threads) || (was.take_work && !now.take_work)
        }
        _ => true,
    }
}

pub(super) fn confirm_access(
    fit: &dyn Fit,
    machine: Option<&str>,
    held: Option<MachineAccess>,
    to: MachineAccess,
) -> Confirming {
    let name = machine.map_or_else(|| "this machine".into(), |name| fit.one_line(name));
    let (question, says, go) = match (held, to) {
        (_, MachineAccess::Limited) => (
            format!("Give {name} limited access?"),
            "It then does the work it is handed and opens no other machine's conversations, files or terminals. A \
             machine that cannot reach the hub keeps serving it as before until it can."
                .to_owned(),
            "Change access",
        ),
        // One work switch is turned at a time.
        (Some(MachineAccess::Full(was)), MachineAccess::Full(now)) if was.run_threads && !now.run_threads => {
            let then = match now.take_work {
                true => "Its projects become checkouts. It keeps taking work from agents on other machines.",
                false => {
                    "With both work switches off it starts no agent turn, and queued messages wait until it can run \
                     work again."
                }
            };
            (
                format!("Stop running threads on {name}?"),
                format!("No thread you start lands there, and active turns finish. {then}"),
                "Turn off",
            )
        }
        (Some(MachineAccess::Full(_)), MachineAccess::Full(now)) => {
            let then = match now.run_threads {
                true => "You can still open its threads from a machine with full access.",
                false => {
                    "With both work switches off it starts no agent turn: active turns finish, and queued messages \
                     wait until it can run work again."
                }
            };
            (
                format!("Stop taking work from agents on {name}?"),
                format!(
                    "Agents on other machines are no longer offered it, and it refuses a task they delegate. A task \
                     already delegated is followed to its end. {then}"
                ),
                "Turn off",
            )
        }
        (_, MachineAccess::Full(_)) => (
            format!("Give {name} full access to the group?"),
            format!(
                "Full access includes other machines' conversations, files, terminals and the shared Linear key. It {}.",
                pairing::does(to)
            ),
            "Change access",
        ),
    };
    Confirming { question, says, go }
}
