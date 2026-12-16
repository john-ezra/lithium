use super::{Action, AgentSettings, Answer, Context, Line, Response, Target, Ticket, choice};
use crate::accounts::provider_name;
use crate::fit::{cut_end, one_line, pre_wrapped, shown_reason};
use lithium_client::data::{
    Configuration, Import, ImportChange, ImportChoice, ImportLibrary, ImportPlan, PeerUpdates, PersonalSkill,
    PersonalSkills,
};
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
    Compare,
    Source(usize, usize),
    Toggle(usize, usize, usize),
    Review,
    Files,
    Back,
    Apply,
}

pub(super) fn start() -> Line {
    choice(Action::Preview(Page::Open), "Import personal skills", "Compare versions and review changes", false)
}

pub struct Preview {
    pending: Option<Ticket>,
    result: Option<Result<Box<PersonalSkills>, String>>,
    detail: Option<Page>,
    draft: Option<Draft>,
}

struct Draft {
    skill: usize,
    choice: ImportChoice,
}

impl AgentSettings {
    pub fn preview_back(&mut self) -> Option<Action> {
        let preview = self.preview.as_mut()?;
        if let Some(page) = preview.detail.take() {
            return Some(Action::Preview(page));
        }
        self.error = None;
        if self.status.as_mut().and_then(|s| s.import_preview.take()).is_some() {
            return Some(Action::Preview(Page::Review));
        }
        if let Some(draft) = preview.draft.take() {
            return Some(Action::Preview(Page::Skill(draft.skill)));
        }
        self.preview = None;
        Some(Action::Preview(Page::Open))
    }

    pub fn reading_preview(&self) -> bool {
        self.preview.as_ref().is_some_and(|preview| preview.detail.is_some())
    }

    pub(super) fn show(&mut self, page: Page, cx: &mut dyn Context) -> Option<Import> {
        if matches!(page, Page::Open | Page::Refresh) {
            if self.preview.as_ref().is_some_and(|preview| preview.pending.is_some()) {
                return None;
            }
            if let Some(status) = &mut self.status {
                status.import_preview = None;
            }
            let ticket = cx.daemons().personal_skills(self.target.remote().map(str::to_owned));
            cx.hear(ticket);
            self.preview = Some(Preview { pending: Some(ticket), result: None, detail: None, draft: None });
            return None;
        }
        let preview = self.preview.as_mut()?;
        let inventory = preview.result.as_ref()?.as_ref().ok()?;
        match page {
            Page::Skill(i) => {
                if let Some(status) = &mut self.status {
                    status.import_preview = None;
                }
                let skill = inventory.skills.get(i)?;
                let only = skill.versions.len() == 1
                    && skill.versions[0].folders.len() == 1
                    && skill.versions[0].problems.is_empty();
                let source = if only { skill.versions[0].folders[0].directory.clone() } else { String::new() };
                preview.draft = Some(Draft {
                    skill: i,
                    choice: ImportChoice {
                        library: None,
                        name: skill.name.clone(),
                        revision: skill.revision.clone(),
                        source,
                        installations: BTreeSet::new(),
                    },
                });
            }
            Page::Source(version, folder) => {
                let draft = preview.draft.as_mut()?;
                draft.choice.source = inventory.skills[draft.skill].versions[version].folders[folder].directory.clone();
            }
            Page::Toggle(version, folder, usage) => {
                let draft = preview.draft.as_mut()?;
                let path = &inventory.skills[draft.skill].versions[version].folders[folder].uses[usage].path;
                if !draft.choice.installations.remove(path) {
                    draft.choice.installations.insert(path.clone());
                }
            }
            Page::Review => return Some(Import::Review(preview.draft.as_ref()?.choice.clone())),
            Page::Apply => {
                let plan = self.status.as_mut()?.import_preview.take()?;
                self.preview = None;
                return Some(Import::Apply(*plan));
            }
            Page::Back => {
                self.preview_back();
            }
            _ => preview.detail = Some(page),
        }
        None
    }
}

impl Preview {
    pub(super) fn choose_library(&mut self, input: super::FolderInput) {
        if let Some(draft) = &mut self.draft {
            draft.choice.library =
                Some(if input.creating { ImportLibrary::CreateAt(input.path) } else { ImportLibrary::Use(input.path) });
        }
    }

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

    pub(super) fn lines(
        &self,
        app: &App,
        status: Option<&Configuration>,
        lines: &mut Vec<Line>,
        width: usize,
        target: &Target,
    ) {
        let say = |lines: &mut Vec<Line>, text: &str| {
            lines.extend(pre_wrapped(app, text, width).into_iter().map(Line::Said));
        };
        let row = |page, name: &str, detail: &str| {
            let name = cut_end(app, name, (width / 3).max(12));
            choice(Action::Preview(page), &name, detail, false)
        };
        if self.detail.is_none() && self.draft.is_none() {
            lines.push(Line::Heading("Import personal skills".into()));
            say(lines, "Choose a skill to compare copies. Review changes before importing.");
        }
        let Some(result) = &self.result else {
            say(lines, "Checking personal skills…");
            return;
        };
        if let Ok(inventory) = result {
            if let Some(draft) = &self.draft {
                let skill = &inventory.skills[draft.skill];
                if let Some(status) = status
                    && let Some(plan) = status.import_preview.as_deref()
                {
                    if self.detail == Some(Page::Files) {
                        lines.push(Line::Heading("Package contents".into()));
                        for file in &plan.files {
                            say(lines, file);
                        }
                    } else {
                        review(app, lines, plan, status.peers.as_deref(), width, target);
                    }
                } else if self.detail == Some(Page::Compare) {
                    details(app, lines, skill, width);
                } else {
                    draft.lines(app, status, lines, skill, width);
                }
                return;
            }
            match self.detail {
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
    lines.push(Line::Heading("Compare personal copies".into()));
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

impl Draft {
    fn lines(
        &self,
        app: &App,
        status: Option<&Configuration>,
        lines: &mut Vec<Line>,
        skill: &PersonalSkill,
        width: usize,
    ) {
        let say = |lines: &mut Vec<Line>, text: &str| {
            lines.extend(pre_wrapped(app, text, width).into_iter().map(Line::Said));
        };
        lines.push(Line::Heading(format!("Import skill · {}", one_line(app, &skill.name))));
        lines.push(choice(Action::Preview(Page::Compare), "Compare copies", &summary(skill), false));
        for (i, version) in skill.versions.iter().enumerate() {
            let group = i + 1;
            if !version.problems.is_empty() {
                say(lines, &format!("Version {group} is incomplete. Open Compare copies for details."));
                continue;
            }
            for (j, folder) in version.folders.iter().enumerate() {
                say(lines, &folder.directory);
                let chosen = self.choice.source == folder.directory;
                lines.push(choice(
                    Action::Preview(Page::Source(i, j)),
                    &format!("Use version {group}"),
                    "Source for the library",
                    chosen,
                ));
            }
        }
        lines.push(Line::Heading("Native installations".into()));
        say(lines, "Choose which paths should follow edits to the library copy.");
        for (i, version) in skill.versions.iter().enumerate().filter(|(_, v)| v.problems.is_empty()) {
            for (j, folder) in version.folders.iter().enumerate() {
                for (k, usage) in folder.uses.iter().enumerate() {
                    if folder.uses[..k].iter().any(|other| other.path == usage.path) {
                        continue;
                    }
                    let providers = folder
                        .uses
                        .iter()
                        .filter(|u| u.path == usage.path)
                        .map(|u| provider_name(&u.provider))
                        .collect::<Vec<_>>()
                        .join(" + ");
                    let chosen = self.choice.installations.contains(&usage.path);
                    say(lines, &format!("Version {} · {}", i + 1, usage.path));
                    lines.push(choice(
                        Action::Preview(Page::Toggle(i, j, k)),
                        &providers,
                        if chosen { "Use library" } else { "Leave alone" },
                        chosen,
                    ));
                }
            }
        }
        lines.push(Line::Heading("Library".into()));
        let library = status.and_then(|s| s.source.as_ref());
        if let Some(library) = library {
            say(lines, &one_line(app, &library.path));
            if library.unavailable {
                say(lines, "Reconnect the library first.");
                return;
            }
        } else {
            lines.push(choice(
                Action::Create,
                "Create a library",
                "Default location or an empty folder",
                matches!(self.choice.library, Some(ImportLibrary::CreateAt(_))),
            ));
            lines.push(choice(
                Action::Use,
                "Use an existing folder",
                "Keep files in place",
                matches!(self.choice.library, Some(ImportLibrary::Use(_))),
            ));
            let Some(ImportLibrary::CreateAt(path) | ImportLibrary::Use(path)) = &self.choice.library else { return };
            say(lines, &one_line(app, path));
        }
        if self.choice.source.is_empty() {
            say(lines, "Choose a complete version first.");
        } else {
            lines.push(choice(Action::Preview(Page::Review), "Review import", "Check files and registrations", false));
        }
    }
}

fn review(
    app: &App,
    lines: &mut Vec<Line>,
    plan: &ImportPlan,
    peers: Option<&PeerUpdates>,
    width: usize,
    target: &Target,
) {
    let say = |lines: &mut Vec<Line>, text: &str| {
        lines.extend(pre_wrapped(app, &one_line(app, text), width).into_iter().map(Line::Said));
    };
    lines.push(Line::Heading(format!("Review import · {}", one_line(app, &plan.choice.name))));
    say(lines, &format!("From {}", plan.choice.source));
    if let Some(library) = &plan.choice.library {
        say(
            lines,
            match library {
                ImportLibrary::CreateAt(_) => {
                    "Set up this library, adding docs/ and AGENTS.md if needed. No global links will change."
                }
                ImportLibrary::Use(_) => "Connect this existing library",
            },
        );
    }
    let action = if plan.reuse { "Reuse matching package" } else { "Copy complete package to" };
    say(lines, &format!("{action} {}", target.path(&plan.destination)));
    if !plan.reuse
        && let Some(peers) = peers
        && let Some(selection) = &peers.plan
    {
        let sharing = if !selection.skills.includes(&plan.choice.name) {
            "Peer updates exclude this skill. The import stays in the selected library."
        } else if peers.worker || selection.receive_only {
            "Peer updates are receive-only. This import stays in the selected library."
        } else {
            "Peer updates can share this skill with machines that include it."
        };
        say(lines, sharing);
    }
    lines.push(choice(Action::Preview(Page::Back), "Back", "Adjust choices", false));
    lines.push(choice(
        Action::Preview(Page::Files),
        "Package contents",
        &format!("{} entries", plan.files.len()),
        false,
    ));
    lines.push(Line::Heading("Native installations".into()));
    for (usage, change) in &plan.registrations {
        say(lines, &format!("{} · {}", provider_name(&usage.provider), usage.path));
        match change {
            ImportChange::Leave => say(lines, "Leave alone"),
            ImportChange::Reuse => say(lines, "Keep existing registration"),
            ImportChange::Automatic => say(lines, "Create link under the existing selection"),
            ImportChange::Replace { backup, managed } => {
                say(lines, &format!("Move original to {}", target.path(backup)));
                say(
                    lines,
                    if *managed {
                        "Replace with a Lithium-managed link"
                    } else {
                        "Replace with a manual link. Deselecting leaves it in place."
                    },
                );
            }
        }
    }
    if plan.registrations.iter().any(|(_, change)| change != &ImportChange::Leave) {
        say(lines, "Library edits reach linked installations even after disconnecting.");
    }
    lines.push(choice(Action::Preview(Page::Apply), "Apply import", "Keep originals", false));
}
