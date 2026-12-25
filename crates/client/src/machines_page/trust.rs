//! Who may change a machine's kind, and what the change costs.

use super::*;

impl<T: Copy + Eq> MachinesPage<T> {
    pub(super) fn kind_blocked(&self) -> Option<&'static str> {
        let group = self.group.as_ref()?;
        if !joining(group) && self.reachable.as_ref().is_some_and(|here| here.kind == MachineKind::Worker) {
            Some("Change roles from a controller or a machine set to Both.")
        } else if self.shown_member().is_some_and(|member| member.off) {
            Some("Switch this machine on here before changing its role.")
        } else {
            None
        }
    }

    pub(super) fn can_set_kind(&self) -> bool {
        self.reachable.is_some() && self.kind_blocked().is_none()
    }

    pub(super) fn explain_kind(&mut self) {
        self.said = self.kind_blocked().map(|why| (why.to_owned(), true));
    }
}

pub(super) fn confirm_kind(fit: &dyn Fit, machine: Option<&str>, kind: MachineKind) -> Confirming {
    let name = machine.map_or_else(|| "this machine".into(), |name| fit.one_line(name));
    let question = format!("Set {name} to {}?", kind_title(kind));
    let access = "Full access includes other machines' conversations, files, terminals and the shared Linear key.";
    let says = match kind {
        MachineKind::Controller => format!(
            "{access} Projects on this machine become inactive and queued turns wait until it can run work again."
        ),
        MachineKind::Both => access.to_owned(),
        MachineKind::Worker => "This machine can receive delegated work only. A machine that cannot reach the hub keeps serving it as before until it can.".into(),
    };
    Confirming { question, says, go: "Change role" }
}
