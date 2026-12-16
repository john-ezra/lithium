use super::{Action, AgentSettings, Answer, Context, Line, Response, Ticket, choice};
use crate::accounts::provider_name;
use crate::fit::{cut_end, one_line, pre_wrapped, shown_reason};
use lithium_client::data::{PersonalSkill, PersonalSkills};
use lithium_client::response::machines::MachinesResponse;
use opentui::prelude::App;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Open,
    Refresh,
    Locations,
    Issues,
    Skill(usize),
}

pub(super) fn start() -> Line {
    choice(Action::Preview(Page::Open), "Import personal skills", "Preview only", false)
}

pub struct Preview {
    pending: Option<Ticket>,
    result: Option<Result<Box<PersonalSkills>, String>>,
    detail: Option<Page>,
}

impl AgentSettings {
    pub fn preview_back(&mut self) -> Option<Action> {
        let preview = self.preview.as_mut()?;
        if let Some(page) = preview.detail.take() {
            return Some(Action::Preview(page));
        }
        self.preview = None;
        Some(Action::Preview(Page::Open))
    }

    pub fn reading_preview(&self) -> bool {
        self.preview.as_ref().is_some_and(|preview| preview.detail.is_some())
    }

    pub(super) fn show(&mut self, page: Page, cx: &mut dyn Context) {
        match page {
            Page::Open | Page::Refresh => {
                if self.preview.as_ref().is_some_and(|preview| preview.pending.is_some()) {
                    return;
                }
                let ticket = cx.daemons().personal_skills();
                cx.hear(ticket);
                self.preview = Some(Preview { pending: Some(ticket), result: None, detail: None });
            }
            _ => {
                if let Some(preview) = &mut self.preview {
                    preview.detail = Some(page);
                }
            }
        }
    }
}

impl Preview {
    pub(super) fn heard(&mut self, ticket: Ticket, answer: &Answer) -> bool {
        if self.pending != Some(ticket) {
            return false;
        }
        self.pending = None;
        self.result = Some(match answer {
            Answer::Response(Response::Machines(MachinesResponse::PersonalSkills(skills))) => Ok(skills.clone()),
            Answer::Response(Response::Refused(why) | Response::Machines(MachinesResponse::Unanswered(why))) => {
                Err(why.clone())
            }
            _ => Err("Connection lost. Refresh to try again.".into()),
        });
        true
    }

    pub(super) fn lines(&self, app: &App, lines: &mut Vec<Line>, width: usize) {
        let say = |lines: &mut Vec<Line>, text: &str| {
            lines.extend(pre_wrapped(app, text, width).into_iter().map(Line::Said));
        };
        let row = |page, name: &str, detail: &str| {
            let name = cut_end(app, name, (width / 3).max(12));
            choice(Action::Preview(page), &name, detail, false)
        };
        if self.detail.is_none() {
            lines.push(Line::Heading("Import preview · This machine".into()));
            say(lines, "Read only. No files or settings will change.");
        }
        let Some(result) = &self.result else {
            say(lines, "Checking personal skills…");
            return;
        };
        if let Ok(inventory) = result {
            match self.detail {
                Some(Page::Skill(index)) => {
                    if let Some(skill) = inventory.skills.get(index) {
                        details(app, lines, skill, width);
                    }
                    return;
                }
                Some(Page::Locations) => {
                    lines.push(Line::Heading("Personal skill locations".into()));
                    for location in &inventory.locations {
                        say(lines, &format!("{} · {}", provider_name(&location.provider), location.path));
                    }
                    return;
                }
                Some(Page::Issues) => {
                    lines.push(Line::Heading("Could not inspect".into()));
                    for issue in &inventory.issues {
                        say(lines, issue);
                    }
                    return;
                }
                _ => {}
            }
            lines.push(row(Page::Locations, "Locations", "Codex, Claude and Antigravity"));
            if !inventory.issues.is_empty() {
                let count = inventory.issues.len();
                let detail = if count == 1 { "1 entry".into() } else { format!("{count} entries") };
                lines.push(row(Page::Issues, "Could not inspect", &detail));
            }
            lines.push(row(Page::Refresh, "Refresh", "Check again"));
            lines.push(Line::Heading(format!("Personal skills · {}", inventory.skills.len())));
            if inventory.skills.is_empty() {
                say(lines, "No personal skills found.");
            }
            for (i, skill) in inventory.skills.iter().enumerate() {
                let providers: BTreeSet<_> = skill
                    .versions
                    .iter()
                    .flat_map(|v| &v.folders)
                    .flat_map(|folder| &folder.uses)
                    .map(|usage| provider_name(&usage.provider))
                    .collect();
                let providers = providers.into_iter().collect::<Vec<_>>().join(", ");
                let detail = format!("{} · {providers}", summary(skill));
                lines.push(row(Page::Skill(i), &one_line(app, &skill.name), &detail));
            }
        } else if let Err(reason) = result {
            say(lines, &shown_reason(app, reason));
            lines.push(row(Page::Refresh, "Refresh", "Try again"));
        }
    }
}

fn summary(skill: &PersonalSkill) -> String {
    if skill.versions.iter().any(|v| !v.problems.is_empty()) {
        return "Incomplete".into();
    }
    if skill.versions.len() > 1 {
        return format!("{} versions", skill.versions.len());
    }
    let folders = &skill.versions[0].folders;
    if folders.len() > 1 {
        format!("{} identical copies", folders.len())
    } else if folders[0].uses.len() > 1 {
        "Shared folder".into()
    } else {
        "Available".into()
    }
}

fn details(app: &App, lines: &mut Vec<Line>, skill: &PersonalSkill, width: usize) {
    let say = |lines: &mut Vec<Line>, text: &str| {
        lines.extend(pre_wrapped(app, text, width).into_iter().map(Line::Said));
    };
    lines.push(Line::Heading("Import preview · Personal skill".into()));
    say(lines, &format!("{} · {}", skill.name, summary(skill)));
    for (i, version) in skill.versions.iter().enumerate() {
        if skill.versions.len() > 1 {
            let copies = version.folders.len();
            let label = if copies > 1 { format!(" · {copies} identical copies") } else { String::new() };
            lines.push(Line::Heading(format!("Version {}{label}", i + 1)));
        }
        for folder in &version.folders {
            let shared = folder.uses.len() > 1;
            if shared || folder.uses.iter().any(|u| u.path != folder.directory) {
                let label = if shared && skill.versions.len() > 1 { "Shared folder" } else { "Folder" };
                say(lines, &format!("{label} · {}", folder.directory));
            }
            for usage in &folder.uses {
                say(lines, &format!("{} · {}", provider_name(&usage.provider), usage.path));
            }
        }
        if !version.problems.is_empty() {
            lines.push(Line::Heading("Comparison incomplete".into()));
            for problem in &version.problems {
                say(lines, problem);
            }
        }
    }
    if !skill.differences.is_empty() {
        lines.push(Line::Heading("Files that differ".into()));
        for difference in &skill.differences {
            say(lines, &format!("{} · {}", difference.path, difference.reason));
        }
    }
}
