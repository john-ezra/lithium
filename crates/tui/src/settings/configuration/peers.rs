use super::{Action, AgentSettings, Configure, Line, choice};
use crate::fit::{one_line, wrapped};
use lithium_client::data::{AgentFolder, PeerPlan, PeerUpdates, SkillSelection};
use opentui::prelude::App;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    Open,
    Mode,
    Access,
    Skill(usize),
    Approve,
    Stop,
    Cancel,
}

fn row(edit: Edit, label: &str, detail: &str, selected: bool) -> Line {
    choice(Action::Peers(edit), label, detail, selected)
}

pub(super) fn start(peers: &PeerUpdates) -> Line {
    let detail = match &peers.plan {
        None => "Off · Review sharing",
        Some(_) if !peers.issues.is_empty() => "Check updates",
        Some(plan) if peers.worker || plan.receive_only => "Receive only",
        _ => "Can edit",
    };
    row(Edit::Open, "Peer updates", detail, peers.plan.is_some())
}

fn names<'a>(folder: &'a AgentFolder, peers: &'a PeerUpdates, draft: &'a PeerPlan) -> Vec<&'a String> {
    let mut names: BTreeSet<_> = folder.skills.iter().collect();
    for member in &peers.machines {
        names.extend(&member.available);
    }
    if let SkillSelection::Selected(selected) = &draft.skills {
        names.extend(selected);
    }
    names.into_iter().collect()
}

impl AgentSettings {
    pub fn peer_back(&mut self) -> Option<Action> {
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
            Edit::Mode => {
                draft.skills = match draft.skills {
                    SkillSelection::All => SkillSelection::Selected(BTreeSet::new()),
                    SkillSelection::Selected(_) => SkillSelection::All,
                }
            }
            Edit::Access if !peers.worker => draft.receive_only = !draft.receive_only,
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

pub(super) fn lines(
    app: &App,
    lines: &mut Vec<Line>,
    width: usize,
    folder: &AgentFolder,
    peers: &PeerUpdates,
    draft: &PeerPlan,
) {
    let say = |lines: &mut Vec<Line>, text: &str| {
        lines.extend(wrapped(app, &one_line(app, text), width).into_iter().map(Line::Said));
    };
    lines.push(Line::Heading(format!("Peer updates · This machine · {}", peers.status)));
    say(lines, &folder.path);
    if !peers.conflicts.is_empty() {
        lines.push(Line::Heading("Conflicts".into()));
        for (i, unit) in peers.conflicts.iter().enumerate() {
            let name = if unit == "instructions" { folder.instructions.as_deref().unwrap_or(unit) } else { unit };
            lines.push(super::conflict::start(app, i, name));
        }
    }
    let shared = match &folder.instructions {
        Some(name) => format!("{name}, docs/ and included skills"),
        None => "docs/ and included skills".to_owned(),
    };
    say(
        lines,
        &format!(
            "The group sees your choices and skill names. Participating machines exchange {shared} over encrypted links."
        ),
    );
    if peers.worker {
        say(lines, "Workers receive and forward accepted updates. Local edits stay here.");
    } else {
        lines.push(row(
            Edit::Access,
            "Local edits",
            if draft.receive_only { "Keep here · Receive only" } else { "Share with peers" },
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
                &one_line(app, name),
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
    if !peers.issues.is_empty() {
        lines.push(Line::Heading("Check local files".into()));
        for issue in &peers.issues {
            say(lines, issue);
        }
    }
    lines.push(choice(Action::Refresh, "Refresh", "Check updates", false));
    if peers.plan.as_ref() != Some(draft) && !folder.unavailable {
        let label = if peers.plan.is_some() { "Apply changes" } else { "Start peer updates" };
        lines.push(row(Edit::Approve, label, "Approve for this machine", false));
    }
    if let Some(plan) = &peers.plan {
        lines.push(row(Edit::Stop, "Stop peer updates", "Keep local files", false));
        if matches!(plan.skills, SkillSelection::Selected(_)) {
            say(lines, "After stopping, each managed harness can link any local skill in its own selection.");
        }
    }
    lines.push(row(Edit::Cancel, "Back", "Agent configuration", false));
}
