//! Projects open one item at a time. Search reads the same rows for every item.

use super::{Act, Add, Edit, Line, Mark, Section, Settings, SettingsValues};
use lithium_client::data::Defaults;
use lithium_client::machine::{Machine, ProjectAt};
use lithium_client::settings::projects::{self, ProjectHeld};
use lithium_client::settings::workflows::WorkflowRow;
use lithium_client::settings::{self, Fit, Providers};

fn project_of(act: Act) -> Option<ProjectAt> {
    match act {
        Act::Project(at)
        | Act::Setup(at)
        | Act::Home(at)
        | Act::Remove(at)
        | Act::Environment(Edit::Open(at))
        | Act::Workflow(WorkflowRow::Open(at))
        | Act::Adding(Add::Open(at)) => Some(at),
        _ => None,
    }
}

fn project(held: &SettingsValues, at: ProjectAt) -> Option<&ProjectHeld> {
    held.projects.iter().find(|project| project.checkouts.iter().any(|checkout| checkout.at == at))
}

impl Settings {
    pub(super) fn project_title(&self, held: &SettingsValues) -> Option<String> {
        let at = self.visible_detail()?;
        let project = project(held, at)?;
        Some(match project.checkouts.as_slice() {
            [only] if at.machine != Machine::HERE => format!("{} on {}", project.name, only.machine),
            _ => project.name.clone(),
        })
    }

    fn visible_detail(&self) -> Option<ProjectAt> {
        match (self.page, self.at) {
            (None, Some(Mark::Setting(_, act))) => project_of(act),
            _ => self.detail,
        }
    }

    pub(super) fn follow_detail(&mut self, held: &SettingsValues) {
        if !matches!(self.page, Some(Section::Projects)) {
            return;
        }
        // Search and the project settings command start at a row inside an item.
        let found = match self.at {
            Some(Mark::Setting(_, act)) => Some(act),
            _ => None,
        };
        let opened = self.detail.or_else(|| project_of(self.cursor.or(found)?));
        // The preferred checkout can change while the project stays open.
        self.detail = opened.and_then(|at| project(held, at)).and_then(ProjectHeld::anchor);
    }

    pub(super) fn projects(&self, held: &SettingsValues, fit: &dyn Fit, indexing: bool) -> Vec<Line> {
        let starts_on = |machine, defaults: &Defaults| {
            projects::starts_on(defaults, |model| fit.one_line(&held.models.name(machine, &model.agent, &model.model)))
        };
        if indexing || held.projects.is_empty() {
            return projects::projects(&held.projects, &starts_on, fit);
        }
        if let Some(at) = self.visible_detail()
            && let Some(project) = project(held, at)
        {
            let mut lines = vec![Line::Heading("Defaults and setup".into())];
            lines.extend(project.settings(&starts_on, fit));
            lines.push(Line::Heading("Checkouts".into()));
            lines.extend(project.places());
            return lines;
        }
        held.projects
            .iter()
            .filter_map(|project| {
                Some(Line::Choice {
                    mark: Mark::Act(Act::Open(project.anchor()?)),
                    name: project.name.clone(),
                    said: project.summary(),
                    chosen: false,
                })
            })
            .collect()
    }

    pub(super) fn providers(&self, held: &SettingsValues, fit: &dyn Fit) -> Vec<Line> {
        let page = Providers {
            hosts: &held.providers,
            sign_ins: &self.sign_ins,
            on: held.on,
            writer: held.writer.as_ref(),
            refreshed: &self.refreshed,
            pending: &|choice| self.provider_pending(Act::Chose(choice)),
            model_name: &|agent, model| held.models.name(held.on, agent, model),
        };
        settings::providers(&page, fit)
    }
}
