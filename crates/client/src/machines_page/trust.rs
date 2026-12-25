//! A review starts with no grants. A refresh may change connectivity without changing who is being approved.

use super::*;

impl<T: Copy + Eq> MachinesPage<T> {
    pub(super) fn check_review(&mut self, group: &MachinesListed) {
        if self.opened != Some(Destination::Permissions) {
            return;
        }
        if group.can_review_group()
            && self.group.as_ref().is_some_and(|before| {
                before.trust.review == group.trust.review && before.member_names == group.member_names
            })
        {
            return;
        }
        self.back();
        if !self.busy() {
            self.said = Some(("The group changed. Your draft was discarded.".into(), true));
        }
    }

    pub(super) fn review_rows(&self, group: &MachinesListed) -> Vec<Row> {
        let mut members: Vec<_> = group.member_names.iter().collect();
        members.sort_by_key(|(_, name)| *name);
        let mut rows: Vec<_> = members.into_iter().map(|(id, _)| Row::Permission(id.clone())).collect();
        if group.member_names.keys().eq(self.roles.keys()) {
            rows.push(Row::ApproveGroup);
        }
        rows
    }

    pub(super) fn review_label(&self, fit: &dyn Fit, id: &MemberId) -> String {
        let Some(group) = &self.group else { return String::new() };
        match group.member_names.get(id) {
            Some(Some(name)) => fit.one_line(name),
            Some(None) => {
                format!("{} (hub)", fit.one_line(group.local_name.as_deref().unwrap_or(pairing::THIS_MACHINE)))
            }
            None => String::new(),
        }
    }

    pub(super) fn review_lines(&self, lines: &mut Lines, group: &MachinesListed) {
        lines.text("Review group permissions".into());
        lines.said("Choose a role for each machine. Pairings stay in place.", 0);
        lines.said("Controller and Both grant access to the group's files, terminals and shared Linear key.", 0);
        lines.drawn.push(Line::Gap);
        for row in self.review_rows(group) {
            match &row {
                Row::Permission(id) => {
                    let name = self.review_label(lines.fit, id);
                    let role = match self.roles.get(id) {
                        Some(kind) => Cell::new(kind_title(*kind), Tone::Foreground),
                        None => Cell::new("Choose a role", Tone::Muted),
                    };
                    let identity = Cell::new(format!("{:.8}", id.0), Tone::Muted);
                    lines.machine(row, name, Some(identity), Some(role));
                }
                Row::ApproveGroup => {
                    lines.drawn.push(Line::Gap);
                    lines.action(row, "Approve permissions");
                }
                _ => {}
            }
        }
    }

    pub(super) fn enter_review(&mut self) {
        match &self.cursor {
            Some(Row::Permission(id)) => {
                let hub = self.group.as_ref().is_some_and(|group| group.member_names.get(id) == Some(&None));
                let first = if hub { MachineKind::Both } else { MachineKind::Worker };
                let kind = self.roles.get(id).copied().unwrap_or(first);
                self.choosing = Some(Choosing::Permission(id.clone(), kind));
            }
            Some(Row::ApproveGroup) if let Some(review) = self.review_action() => {
                self.confirm(Prompt::ApproveGroup(review))
            }
            _ => {}
        }
    }

    pub(super) fn choose_permission(&mut self, id: MemberId, kind: MachineKind) {
        let Some(group) = &self.group else { return };
        if self.opened != Some(Destination::Permissions) || !group.member_names.contains_key(&id) {
            return;
        }
        self.roles.insert(id, kind);
        self.choosing = None;
        self.cursor = self.review_rows(group).into_iter().find(|row| match row {
            Row::Permission(id) => !self.roles.contains_key(id),
            _ => true,
        });
    }

    fn review_action(&self) -> Option<HubAction> {
        let group = self.group.as_ref()?;
        if !group.can_review_group() || !group.member_names.keys().eq(self.roles.keys()) {
            return None;
        }
        Some(HubAction::Review { group: group.trust.review?, roles: self.roles.clone() })
    }

    pub(super) fn member_kind(&self, member: &Member) -> &'static str {
        if self.group.as_ref().is_some_and(|group| group.trust.review.is_some()) {
            "Unreviewed"
        } else {
            kind_title(member.kind)
        }
    }

    pub(super) fn kind_blocked(&self) -> Option<&'static str> {
        let group = self.group.as_ref()?;
        if group.trust.review.is_some() {
            Some("Review group permissions on the hub first.")
        } else if group.trust.conflict {
            Some("Reconnect to the hub to resolve conflicting permissions.")
        } else if !joining(group) && self.reachable.as_ref().is_some_and(|here| here.kind == MachineKind::Worker) {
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
        MachineKind::Worker => "This machine can receive delegated work only. Offline members may keep granting its old access until they learn of the change.".into(),
    };
    Confirming { question, says, go: "Change role" }
}
