use super::{Action, AgentSettings, Configuration, Line, choice};
use crate::accounts::provider_name;
use crate::fit::{one_line, wrapped};
use lithium_client::data::{Harness, NativeSkills, SkillChange, SkillPlan, SkillSelection};
use opentui::prelude::App;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Open(Harness),
    All,
    Selected,
    Toggle(usize),
    Review,
    Back,
    Item(usize),
    Apply,
    Stop,
}

pub(in crate::settings) struct Draft {
    harness: Harness,
    selection: SkillSelection,
    detail: Option<usize>,
}

fn row(page: Page, name: &str, detail: &str, selected: bool) -> Line {
    choice(Action::Native(page), name, detail, selected)
}

pub(super) fn choices(status: &Configuration, lines: &mut Vec<Line>) {
    lines.push(Line::Heading("Native skills".into()));
    lines.push(Line::Said("Use the same skills here and in standalone sessions.".into()));
    for harness in Harness::ALL {
        let current = status.native_skills.get(&harness);
        let detail = if let Some(active) = current {
            let selected = match &active.selection {
                SkillSelection::All => "All skills".to_owned(),
                SkillSelection::Selected(names) => format!("{} selected", names.len()),
            };
            let blocked = active.changes.values().filter(|s| matches!(s, SkillChange::Blocked(_))).count();
            if active.problem.is_some() {
                "Needs attention".into()
            } else if blocked > 0 {
                format!("{selected} · {blocked} blocked")
            } else if active.changes.values().any(|s| matches!(s, SkillChange::Link | SkillChange::Remove)) {
                format!("{selected} · pending")
            } else {
                selected
            }
        } else if status.providers.contains_key(harness.id()) {
            "Lithium only".into()
        } else {
            "Unmanaged".into()
        };
        lines.push(row(Page::Open(harness), provider_name(harness.id()), &detail, current.is_some()));
    }
}

impl AgentSettings {
    pub(super) fn native(&mut self, page: Page) -> Option<NativeSkills> {
        let status = self.status.as_mut()?;
        if let Page::Open(harness) = page {
            status.skill_preview = None;
            let selection = status.native_skills.get(&harness).map(|s| s.selection.clone()).unwrap_or_default();
            self.draft = Some(Draft { harness, selection, detail: None });
            return None;
        }
        let draft = self.draft.as_mut()?;
        let harness = draft.harness;
        match page {
            Page::All => draft.selection = SkillSelection::All,
            Page::Selected => {
                if draft.selection == SkillSelection::All {
                    draft.selection = SkillSelection::Selected(Default::default());
                }
            }
            Page::Toggle(i) => {
                let name = status.source.as_ref()?.skills.get(i)?;
                if let SkillSelection::Selected(names) = &mut draft.selection
                    && !names.remove(name)
                {
                    names.insert(name.clone());
                }
            }
            Page::Review => return Some(NativeSkills::Review { harness, selection: draft.selection.clone() }),
            Page::Item(i) => draft.detail = (draft.detail != Some(i)).then_some(i),
            Page::Back => {
                self.native_back();
            }
            Page::Apply => {
                let plan = status.skill_preview.take()?;
                self.draft = None;
                return Some(NativeSkills::Apply(*plan));
            }
            Page::Stop => {
                self.draft = None;
                return Some(NativeSkills::Stop(harness));
            }
            Page::Open(_) => {}
        }
        None
    }

    pub(in crate::settings) fn native_back(&mut self) -> Option<Action> {
        let draft = self.draft.as_mut()?;
        if self.status.as_mut()?.skill_preview.take().is_some() {
            draft.detail = None;
            return Some(Action::Native(Page::Review));
        }
        Some(Action::Native(Page::Open(self.draft.take()?.harness)))
    }
}

impl Draft {
    pub(super) fn lines(&self, app: &App, status: &Configuration, lines: &mut Vec<Line>, width: usize) {
        let provider = provider_name(self.harness.id());
        let say = |lines: &mut Vec<Line>, text: &str| {
            lines.extend(wrapped(app, &one_line(app, text), width).into_iter().map(Line::Said));
        };
        if let Some(plan) = &status.skill_preview {
            lines.push(Line::Heading(format!("Review changes · {provider}")));
            say(lines, &format!("From {}/skills", plan.library));
            say(lines, &format!("To {}", plan.destination));
            say(
                lines,
                match plan.selection {
                    SkillSelection::All => "All skills includes future additions. Existing files stay in place.",
                    SkillSelection::Selected(_) => "Only selected skills will be linked. Existing files stay in place.",
                },
            );
            lines.push(row(Page::Back, "Back", "Adjust selection", false));
            for (i, (name, change)) in plan.changes.iter().enumerate() {
                let (label, detail) = match change {
                    SkillChange::Link => ("Create link", None),
                    SkillChange::Remove => ("Remove Lithium link", None),
                    SkillChange::Linked => ("Keep link", None),
                    SkillChange::Existing(path) => ("Keep existing · details", Some(path)),
                    SkillChange::Blocked(problem) => ("Blocked · details", Some(problem)),
                };
                lines.push(row(Page::Item(i), &one_line(app, name), label, false));
                if self.detail == Some(i) {
                    say(lines, &format!("{}/{}", plan.destination, name));
                    if let Some(reason) = detail {
                        say(lines, reason);
                    }
                }
            }
            let blocked = plan.changes.values().any(|change| matches!(change, SkillChange::Blocked(_)));
            lines.push(row(
                Page::Apply,
                if blocked { "Apply available changes" } else { "Apply changes" },
                "Save selection",
                false,
            ));
            return;
        }
        lines.push(Line::Heading(format!("Native skills · {provider}")));
        let current = status.native_skills.get(&self.harness);
        if let Some(SkillPlan { problem: Some(problem), .. }) = current {
            say(lines, problem);
        }
        if status.providers.contains_key(self.harness.id()) {
            say(lines, "Turn off Lithium-only delivery for this provider before linking native skills.");
            lines.push(row(Page::Back, "Back", "Agent configuration", false));
            return;
        }
        let all = self.selection == SkillSelection::All;
        lines.push(row(Page::All, "All skills", "Include future skills", all));
        lines.push(row(Page::Selected, "Selected skills", "Only the skills you pick", !all));
        lines.push(row(Page::Review, "Review changes", "Check locations and conflicts", false));
        if current.is_some() {
            lines.push(row(Page::Stop, "Stop managing", "Leave links in place", false));
        }
        if let Some(folder) = &status.source
            && !all
        {
            lines.push(Line::Heading("Select skills".into()));
            for (i, name) in folder.skills.iter().enumerate() {
                let on = self.selection.includes(name);
                lines.push(row(Page::Toggle(i), &one_line(app, name), if on { "Included" } else { "Excluded" }, on));
            }
        }
    }
}
