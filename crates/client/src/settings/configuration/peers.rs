use super::{Action, AgentSettings, Fit, Line, Question, choice};
use crate::data::{
    AgentFolder, Configure, LibraryItemState, PeerPlan, PeerUpdates, ResolutionChoice, Resolve, SkillSelection,
};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    Open,
    Manage,
    Mode,
    Access,
    Skill(usize),
    Approve,
    Stop,
    Cancel,
}

fn row<A: From<Action>>(edit: Edit, label: &str, detail: &str, selected: bool) -> Line<A> {
    choice(Action::Peers(edit), label, detail, selected)
}

pub(super) fn start<A: From<Action>>(peers: &PeerUpdates) -> Line<A> {
    let detail = match &peers.plan {
        None => "Off · Review sharing",
        Some(_) if !peers.issues.is_empty() => "Check updates",
        Some(plan) if peers.limited || plan.receive_only => "Receive only",
        _ => "Can edit",
    };
    row(Edit::Open, "Peer updates", detail, peers.plan.is_some())
}

fn names<'a>(folder: &'a AgentFolder, peers: &'a PeerUpdates, draft: &'a PeerPlan) -> Vec<&'a String> {
    let mut names: BTreeSet<_> = folder.skills.iter().collect();
    names.extend(&peers.shared_skills);
    for member in &peers.machines {
        names.extend(&member.available);
    }
    if let SkillSelection::Selected(selected) = &draft.skills {
        names.extend(selected);
    }
    names.into_iter().collect()
}

impl<T: Copy + Eq> AgentSettings<T> {
    pub(super) fn peer_back(&mut self) -> Option<Action> {
        if std::mem::take(&mut self.managing_items) {
            return Some(Action::Peers(Edit::Manage));
        }
        self.peer_plan.take().map(|_| Action::Peers(Edit::Open))
    }

    pub(super) fn edit_peers(&mut self, edit: Edit) -> Option<Configure> {
        let status = self.status.as_ref()?;
        let folder = status.source.as_ref()?;
        let peers = status.peers.as_ref()?;
        if edit == Edit::Open {
            self.peer_plan = Some(peers.plan.clone().unwrap_or_default());
            return Some(Configure::Status);
        }
        let draft = self.peer_plan.as_mut()?;
        match edit {
            Edit::Manage => self.managing_items = !self.managing_items,
            Edit::Mode => {
                draft.skills = match draft.skills {
                    SkillSelection::All => SkillSelection::Selected(BTreeSet::new()),
                    SkillSelection::Selected(_) => SkillSelection::All,
                }
            }
            Edit::Access if !peers.limited => draft.receive_only = !draft.receive_only,
            Edit::Skill(index) => {
                let name = (*names(folder, peers, draft).get(index)?).clone();
                if let SkillSelection::Selected(selected) = &mut draft.skills
                    && !selected.remove(&name)
                {
                    selected.insert(name);
                }
            }
            Edit::Cancel => self.peer_plan = None,
            Edit::Approve | Edit::Stop => {
                let plan = (edit == Edit::Approve).then(|| draft.clone());
                return Some(Configure::Peers {
                    folder: folder.path.clone(),
                    instructions: folder.instructions.clone(),
                    plan,
                });
            }
            _ => {}
        }
        None
    }
}

pub(super) fn lines<A: From<Action>>(
    fit: &dyn Fit,
    lines: &mut Vec<Line<A>>,
    folder: &AgentFolder,
    peers: &PeerUpdates,
    draft: Option<&PeerPlan>,
) {
    let say = |lines: &mut Vec<Line<A>>, text: &str| {
        lines.extend(fit.wrapped(&fit.one_line(text)).into_iter().map(Line::Said));
    };
    lines.push(Line::Heading(format!("Peer updates · {}", peers.status)));
    say(lines, &folder.path);
    if !peers.conflicts.is_empty() {
        lines.push(Line::Heading("Conflicts".into()));
        for (i, unit) in peers.conflicts.iter().enumerate() {
            let name = if unit == "instructions" { folder.instructions.as_deref().unwrap_or(unit) } else { unit };
            lines.push(super::conflict::start(fit, i, name));
        }
    }
    let editable = !peers.limited && peers.plan.as_ref().is_some_and(|p| !p.receive_only);
    for (i, item) in peers.items.iter().enumerate() {
        let name = fit.one_line(&item.name);
        match item.state {
            LibraryItemState::Present => {}
            LibraryItemState::Missing => {
                lines.push(Line::Heading(format!("Missing from the library · {name}")));
                let detail = if editable { "Resume peer updates" } else { "Restore this copy only" };
                lines.push(choice(Action::Restore(i, None), "Restore", detail, false));
                if editable {
                    lines.push(choice(Action::Delete(Some(i)), "Confirm deletion", "Remove from group", false));
                }
            }
            LibraryItemState::Deleted => {
                lines.push(Line::Heading(format!("Deleted · {name}")));
                for (index, days) in item.recovery.iter().enumerate() {
                    let label = if item.recovery.len() == 1 {
                        "Recover skill".into()
                    } else {
                        format!("Recover copy {}", index + 1)
                    };
                    let unit = if *days == 1 { "day" } else { "days" };
                    lines.push(choice(
                        Action::Restore(i, Some(index)),
                        &label,
                        &format!("Share again · {days} {unit} left"),
                        false,
                    ));
                }
            }
        }
    }
    if let Some(draft) = draft {
        if !peers.conflicts.is_empty() || peers.items.iter().any(|i| i.state != LibraryItemState::Present) {
            lines.push(Line::Heading("Sharing".into()));
        }
        let shared = match &folder.instructions {
            Some(name) => format!("{name}, docs/ and included skills"),
            None => "docs/ and included skills".to_owned(),
        };
        say(
            lines,
            &format!(
                "The group sees your choices and skill names. The hub keeps a copy of {shared}, even when it uses none of them. Updates travel through the hub over encrypted links."
            ),
        );
        if peers.limited {
            say(
                lines,
                "A machine with limited access receives updates through the hub and keeps its own edits private.",
            );
        } else {
            lines.push(row(
                Edit::Access,
                "Local edits",
                if draft.receive_only { "Receive only" } else { "Share with peers" },
                false,
            ));
        }
        let (mode, help) = match draft.skills {
            SkillSelection::All => ("All skills", "Includes all current and future skills."),
            SkillSelection::Selected(_) => (
                "Selected skills",
                "Only checked skills can be shared or linked to a harness. Existing files and links stay in place.",
            ),
        };
        lines.push(row(Edit::Mode, "Skills", mode, false));
        say(lines, help);
        if matches!(draft.skills, SkillSelection::Selected(_)) {
            let names = names(folder, peers, draft);
            if names.is_empty() {
                say(lines, "No skills available yet. Refresh after another machine joins.");
            }
            for (i, name) in names.iter().enumerate() {
                let selected = draft.skills.includes(name);
                lines.push(row(
                    Edit::Skill(i),
                    &fit.one_line(name),
                    if selected { "Included" } else { "Excluded" },
                    selected,
                ));
            }
        }
        if !peers.machines.is_empty() {
            lines.push(Line::Heading("Other machines · Last check".into()));
            for member in &peers.machines {
                let mut text = format!("{} · {}", member.name, member.status);
                if let Some(plan) = &member.plan {
                    text.push_str(if plan.receive_only { " · Receive only" } else { " · Can edit" });
                    match &plan.skills {
                        SkillSelection::All => text.push_str(" · All skills"),
                        SkillSelection::Selected(names) if names.is_empty() => text.push_str(" · No skills"),
                        SkillSelection::Selected(names) => text.push_str(&format!(
                            " · Selected skills · {}",
                            names.iter().cloned().collect::<Vec<_>>().join(", ")
                        )),
                    }
                }
                say(lines, &text);
            }
        }
    }
    if !peers.issues.is_empty() {
        lines.push(Line::Heading("Check local files".into()));
        for issue in &peers.issues {
            say(lines, issue);
        }
    }
    lines.push(choice(Action::Refresh, "Refresh", "Check updates", false));
    if peers.items.iter().any(|i| i.state == LibraryItemState::Present) {
        lines.push(row(Edit::Manage, "Delete from group", "Choose a skill or document", false));
    }
    if let Some(draft) = draft
        && peers.plan.as_ref() != Some(draft)
        && !folder.unavailable
    {
        let label = if peers.plan.is_some() { "Apply changes" } else { "Start peer updates" };
        lines.push(row(Edit::Approve, label, "Approve sharing", false));
    }
    if draft.is_some()
        && let Some(plan) = &peers.plan
    {
        lines.push(row(Edit::Stop, "Stop peer updates", "Keep local files", false));
        if matches!(plan.skills, SkillSelection::Selected(_)) {
            say(lines, "After stopping, each managed harness can link any local skill in its own selection.");
        }
    }
    lines.push(row(Edit::Cancel, "Back", "Library settings", false));
}

pub(super) fn present<A: From<Action>>(fit: &dyn Fit, lines: &mut Vec<Line<A>>, peers: &PeerUpdates) {
    lines.push(Line::Heading("Delete from group".into()));
    lines.push(row(Edit::Manage, "Back", "Peer updates", false));
    for (i, item) in peers.items.iter().enumerate() {
        if item.state == LibraryItemState::Present {
            lines.push(choice(Action::Delete(Some(i)), &fit.one_line(&item.name), "Review deletion", false));
        }
    }
}

impl<T: Copy + Eq> AgentSettings<T> {
    pub(super) fn deletion_question(&self, index: Option<usize>, fit: &dyn Fit) -> Option<Question> {
        let status = self.status.as_ref()?;
        let name = match index {
            Some(i) => &status.peers.as_ref()?.items.get(i)?.name,
            None => &status.conflict.as_ref()?.name,
        };
        let retention = if name.starts_with("skills/") {
            "You can recover this skill for 30 days."
        } else {
            "This document has no recovery period."
        };
        let question = format!("Delete {} from the library on all participating machines?", fit.one_line(name));
        Some(Question { question, says: retention.to_owned() })
    }

    pub(super) fn removal(&mut self, action: Action) -> Option<Configure> {
        let status = self.status.as_ref()?;
        self.managing_items = false;
        let key = |i: usize| Some(status.peers.as_ref()?.items.get(i)?.key.clone());
        match action {
            Action::Delete(Some(i)) => Some(Configure::Delete(key(i)?)),
            Action::Delete(None) => {
                let result = status.conflict.as_ref()?.preview.as_ref()?;
                if result.choice != ResolutionChoice::Delete {
                    return None;
                }
                Some(Configure::Resolve(Box::new(Resolve::Accept(result.clone()))))
            }
            Action::Restore(i, backup) => Some(Configure::Restore { key: key(i)?, backup }),
            _ => None,
        }
    }
}
