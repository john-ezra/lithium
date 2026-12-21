use super::machines::Target;
use super::{Action, AgentSettings, Fit, Line, choice};
use crate::data::{Configuration, Harness, InstructionChange, NativeSkills, SkillChange, SkillPlan, SkillSelection};
use crate::models::provider_name;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Open(Harness),
    Global,
    All,
    Selected,
    Toggle(usize),
    Review,
    Back,
    Item(usize),
    Apply,
    Overwrite,
    Stop,
}

pub(super) struct Draft {
    harness: Harness,
    selection: SkillSelection,
    instructions: bool,
    names: Vec<String>,
    detail: Option<usize>,
    repair: bool,
}

fn row<A: From<Action>>(page: Page, name: &str, detail: &str, selected: bool) -> Line<A> {
    choice(Action::Native(page), name, detail, selected)
}

pub(super) fn repairs<A: From<Action>>(status: &Configuration, lines: &mut Vec<Line<A>>) {
    let Some(report) = &status.report else { return };
    for &harness in &report.providers {
        if let Some(plan) = status.native_skills.get(&harness)
            && (plan.changes.values().any(|c| matches!(c, SkillChange::Conflict(_) | SkillChange::Blocked(_)))
                || matches!(
                    plan.instructions.change,
                    InstructionChange::Conflict(_) | InstructionChange::Blocked(_) | InstructionChange::Switch(_)
                ))
        {
            lines.push(row(Page::Open(harness), provider_name(harness.id()), "Review conflicts", false));
        }
    }
}

pub(super) fn choices<A: From<Action>>(status: &Configuration, lines: &mut Vec<Line<A>>) {
    lines.push(Line::Heading("Harnesses".into()));
    lines.push(Line::Said("Choose a harness to manage its links.".into()));
    for harness in Harness::ALL {
        let current = status.native_skills.get(&harness);
        let detail = if let Some(active) = current {
            let selected = match &active.selection {
                SkillSelection::All => "All skills".to_owned(),
                SkillSelection::Selected(names) => format!("{} selected", names.len()),
            };
            let selected = if active.instructions.included { format!("Global file · {selected}") } else { selected };
            let conflicts = active.changes.values().any(|c| matches!(c, SkillChange::Conflict(_)))
                || matches!(active.instructions.change, InstructionChange::Conflict(_));
            let blocked = active.changes.values().filter(|s| matches!(s, SkillChange::Blocked(_))).count()
                + usize::from(matches!(active.instructions.change, InstructionChange::Blocked(_)));
            if active.problem.is_some() {
                "Needs attention".into()
            } else if conflicts {
                format!("{selected} · conflict")
            } else if blocked > 0 {
                format!("{selected} · {blocked} blocked")
            } else if active.changes.values().any(|s| matches!(s, SkillChange::Link | SkillChange::Remove))
                || matches!(
                    active.instructions.change,
                    InstructionChange::Link | InstructionChange::Switch(_) | InstructionChange::Remove
                )
            {
                format!("{selected} · pending")
            } else {
                selected
            }
        } else {
            "Manual".into()
        };
        lines.push(row(Page::Open(harness), provider_name(harness.id()), &detail, current.is_some()));
    }
}

impl<T: Copy + Eq> AgentSettings<T> {
    pub(super) fn native(&mut self, page: Page) -> Option<NativeSkills> {
        let status = self.status.as_mut()?;
        if let Page::Open(harness) = page {
            status.skill_preview = None;
            let active = status.native_skills.get(&harness);
            let selection = active.map(|s| s.selection.clone()).unwrap_or_default();
            let folder = status.source.as_ref()?;
            let present = folder.instructions.as_ref().is_some_and(|name| folder.documents.contains(name));
            let instructions = active.map_or(present, |s| s.instructions.included);
            let mut names = folder.skills.clone();
            if let SkillSelection::Selected(selected) = &selection {
                names.extend(selected.iter().cloned());
                names.sort();
                names.dedup();
            }
            let repair = status.report.as_ref().is_some_and(|report| report.following);
            self.draft =
                Some(Draft { harness, selection: selection.clone(), instructions, names, detail: None, repair });
            if repair {
                return Some(NativeSkills::Review { harness, selection, instructions: Some(instructions) });
            }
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
                let name = draft.names.get(i)?;
                if let SkillSelection::Selected(names) = &mut draft.selection
                    && !names.remove(name)
                {
                    names.insert(name.clone());
                }
            }
            Page::Global | Page::Review => {
                if page == Page::Global {
                    draft.instructions = !draft.instructions;
                    status.skill_preview.take()?;
                }
                draft.detail = None;
                return Some(NativeSkills::Review {
                    harness,
                    selection: draft.selection.clone(),
                    instructions: Some(draft.instructions),
                });
            }
            Page::Item(i) => draft.detail = (draft.detail != Some(i)).then_some(i),
            Page::Back => {
                self.native_back();
            }
            Page::Apply | Page::Overwrite => {
                let plan = status.skill_preview.take()?;
                self.draft = None;
                return Some(if page == Page::Overwrite {
                    NativeSkills::Overwrite(*plan)
                } else {
                    NativeSkills::Apply(*plan)
                });
            }
            Page::Stop => {
                self.draft = None;
                return Some(NativeSkills::Stop(harness));
            }
            Page::Open(_) => {}
        }
        None
    }

    pub(super) fn native_back(&mut self) -> Option<Action> {
        let draft = self.draft.as_mut()?;
        if self.status.as_mut()?.skill_preview.take().is_some() && !draft.repair {
            draft.detail = None;
            return Some(Action::Native(Page::Review));
        }
        Some(Action::Native(Page::Open(self.draft.take()?.harness)))
    }
}

impl Draft {
    pub(super) fn lines<A: From<Action>, T>(
        &self,
        fit: &dyn Fit,
        status: &Configuration,
        lines: &mut Vec<Line<A>>,
        target: &Target<T>,
    ) {
        let provider = provider_name(self.harness.id());
        let say = |lines: &mut Vec<Line<A>>, text: &str| {
            lines.extend(fit.wrapped(&fit.one_line(text)).into_iter().map(Line::Said));
        };
        if let Some(plan) = &status.skill_preview {
            lines.push(Line::Heading(format!("Review changes · {provider}")));
            lines.push(row(Page::Back, "Back", if self.repair { "Library" } else { "Adjust selection" }, false));
            let global = &plan.instructions;
            let label = match &global.change {
                InstructionChange::Link => "Create link",
                InstructionChange::Switch(_) => "Switch link",
                InstructionChange::Linked => "Keep link",
                InstructionChange::Remove => "Remove Lithium link",
                InstructionChange::Existing(_) => "Keep existing link",
                InstructionChange::Unchanged => "Leave as is",
                InstructionChange::Conflict(_) => "Conflict",
                InstructionChange::Blocked(_) => "Blocked",
            };
            if self.repair {
                say(lines, &format!("Global file · {label}"));
            } else {
                lines.push(row(Page::Global, "Global file", label, global.included));
            }
            if let Some(source) = &global.source {
                say(lines, &format!("From {}", target.path(source)));
            }
            let destination = match &global.change {
                InstructionChange::Existing(path) => path,
                _ => &global.destination,
            };
            say(lines, &format!("To {}", target.path(destination)));
            if let InstructionChange::Switch(previous) = &global.change {
                say(lines, &format!("Current file · {}", target.path(previous)));
            }
            if let InstructionChange::Conflict(original) = &global.change {
                say(lines, &format!("Backup if replaced · {}", target.path(&original.backup)));
            }
            if let InstructionChange::Blocked(problem) = &global.change {
                say(lines, problem);
            }
            for other in &global.other_files {
                if other != destination {
                    say(lines, &format!("Keep {}", target.path(other)));
                }
            }
            if matches!(
                global.change,
                InstructionChange::Link | InstructionChange::Switch(_) | InstructionChange::Conflict(_)
            ) {
                say(lines, "Editing this file changes it for every linked harness.");
            }
            lines.push(Line::Heading("Skills".into()));
            say(lines, &format!("From {}/skills", target.path(&plan.library)));
            say(lines, &format!("To {}", target.path(&plan.destination)));
            say(
                lines,
                match plan.selection {
                    SkillSelection::All => "New skills will be linked automatically.",
                    SkillSelection::Selected(_) => "Only selected skills will be linked.",
                },
            );
            for (i, (name, change)) in plan.changes.iter().enumerate() {
                let (label, detail) = match change {
                    SkillChange::Link => ("Create link", None),
                    SkillChange::Remove => ("Remove Lithium link", None),
                    SkillChange::Linked => ("Keep link", None),
                    SkillChange::Existing(path) => ("Keep existing · details", Some(path)),
                    SkillChange::Conflict(original) => ("Conflict · details", Some(&original.backup)),
                    SkillChange::Blocked(problem) => ("Blocked · details", Some(problem)),
                };
                lines.push(row(Page::Item(i), &fit.one_line(name), label, false));
                if self.detail == Some(i) {
                    say(lines, &format!("{}/{}", target.path(&plan.destination), name));
                    if let Some(reason) = detail {
                        if matches!(change, SkillChange::Conflict(_)) {
                            say(lines, &format!("Backup if replaced · {}", target.path(reason)));
                        } else {
                            say(lines, reason);
                        }
                    }
                }
            }
            if matches!(global.change, InstructionChange::Conflict(_))
                || plan.changes.values().any(|c| matches!(c, SkillChange::Conflict(_)))
            {
                say(
                    lines,
                    "Replace conflicting files with links to Lithium’s versions? Originals are saved outside the skills folder.",
                );
                lines.push(row(Page::Apply, "Keep existing files", "Apply other changes", false));
                lines.push(row(Page::Overwrite, "Replace conflicts", "Use Lithium’s versions", false));
                return;
            }
            let blocked = matches!(global.change, InstructionChange::Blocked(_))
                || plan.changes.values().any(|change| matches!(change, SkillChange::Blocked(_)));
            lines.push(row(
                Page::Apply,
                if blocked { "Apply available changes" } else { "Apply changes" },
                "Save selection",
                false,
            ));
            return;
        }
        if self.repair {
            lines.push(row(Page::Back, "Back", "Library", false));
            return;
        }
        lines.push(Line::Heading(format!("Manage {provider}")));
        let current = status.native_skills.get(&self.harness);
        if let Some(SkillPlan { problem: Some(problem), .. }) = current {
            say(lines, problem);
        }
        if status
            .peers
            .as_ref()
            .and_then(|p| p.plan.as_ref())
            .is_some_and(|p| matches!(p.skills, SkillSelection::Selected(_)))
        {
            say(lines, "Only skills selected for peer updates can get new links. Existing links stay in place.");
        }
        let selected = status.source.as_ref().and_then(|f| f.instructions.as_deref());
        let label = if self.instructions {
            selected.unwrap_or("Choose a file first")
        } else if current.is_some_and(|plan| plan.instructions.included) {
            "Exclude from management"
        } else {
            "Leave as is"
        };
        lines.push(row(Page::Global, "Global file", &fit.one_line(label), self.instructions));
        let all = self.selection == SkillSelection::All;
        lines.push(row(Page::All, "All skills", "Include future skills", all));
        lines.push(row(Page::Selected, "Selected skills", "Only the skills you pick", !all));
        lines.push(row(Page::Review, "Review changes", "Check locations and conflicts", false));
        if current.is_some() {
            lines.push(row(Page::Stop, "Stop managing", "Leave links in place", false));
        }
        if !all {
            lines.push(Line::Heading("Select skills".into()));
            for (i, name) in self.names.iter().enumerate() {
                let on = self.selection.includes(name);
                lines.push(row(Page::Toggle(i), &fit.one_line(name), if on { "Included" } else { "Excluded" }, on));
            }
        }
    }
}
