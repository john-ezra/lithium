//! Projects and providers open one item at a time. Search reads the same rows for every item.

use super::{Act, Add, Edit, Line, Mark, Section, Settings, SettingsValues};
use lithium_client::data::Defaults;
use lithium_client::machine::{Machine, ProjectAt};
use lithium_client::settings::projects::{self, ProjectHeld};
use lithium_client::settings::{self, Choice, Fit, Providers};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detail {
    Project(ProjectAt),
    Host(Machine),
}

impl Detail {
    fn row(self, name: &str, said: String) -> Line {
        Line::Choice { mark: Mark::Act(Act::Open(self)), name: name.to_owned(), said, chosen: false }
    }

    pub(super) fn title(self, held: &SettingsValues) -> Option<String> {
        match self {
            Self::Project(at) => {
                let project = project(held, at)?;
                Some(match project.checkouts.as_slice() {
                    [only] if at.machine != Machine::HERE => format!("{} on {}", project.name, only.machine),
                    _ => project.name.clone(),
                })
            }
            Self::Host(machine) => Some(held.providers.iter().find(|host| host.machine == machine)?.name.clone()),
        }
    }

    fn of(act: Act, on: Machine) -> Option<Self> {
        match act {
            Act::Project(at)
            | Act::Setup(at)
            | Act::Home(at)
            | Act::Remove(at)
            | Act::Environment(Edit::Open(at))
            | Act::Adding(Add::Open(at)) => Some(Self::Project(at)),
            Act::Chose(
                Choice::Connect(machine)
                | Choice::Provider(machine, _)
                | Choice::Accounts(machine)
                | Choice::Proxies(machine)
                | Choice::ShowAccounts(machine, _)
                | Choice::RefreshProviders(machine),
            ) => Some(Self::Host(machine)),
            Act::Chose(Choice::Writer) => Some(Self::Host(on)),
            _ => None,
        }
    }
}

fn project(held: &SettingsValues, at: ProjectAt) -> Option<&ProjectHeld> {
    held.projects.iter().find(|project| project.checkouts.iter().any(|checkout| checkout.at == at))
}

impl Settings {
    pub(super) fn visible_detail(&self, held: &SettingsValues) -> Option<Detail> {
        match (self.page, self.at) {
            (None, Some(Mark::Setting(_, act))) => Detail::of(act, held.on),
            _ => self.detail,
        }
    }

    pub(super) fn follow_detail(&mut self, held: &SettingsValues) {
        if !matches!(self.page, Some(Section::Projects | Section::Providers)) {
            return;
        }
        // Search and the project settings command start at a row inside an item.
        let found = match self.at {
            Some(Mark::Setting(_, act)) => Some(act),
            _ => None,
        };
        let opened = self.detail.or_else(|| Detail::of(self.cursor.or(found)?, held.on));
        // The preferred checkout can change while the project stays open.
        self.detail = match opened {
            Some(Detail::Project(at)) => project(held, at).and_then(ProjectHeld::anchor).map(Detail::Project),
            Some(Detail::Host(machine)) if held.providers.iter().any(|host| host.machine == machine) => opened,
            _ => None,
        };
    }

    pub(super) fn projects(&self, held: &SettingsValues, fit: &dyn Fit, indexing: bool) -> Vec<Line> {
        let starts_on = |machine, defaults: &Defaults| {
            projects::starts_on(defaults, |model| fit.one_line(&held.models.name(machine, &model.agent, &model.model)))
        };
        if indexing || held.projects.is_empty() {
            return projects::projects(&held.projects, &starts_on, fit);
        }
        if let Some(Detail::Project(at)) = self.visible_detail(held)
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
            .filter_map(|project| Some(Detail::Project(project.anchor()?).row(&project.name, project.summary())))
            .collect()
    }

    pub(super) fn providers(&self, held: &SettingsValues, fit: &dyn Fit, indexing: bool) -> Vec<Line> {
        let page = Providers {
            hosts: &held.providers,
            sign_ins: &self.sign_ins,
            on: held.on,
            writer: held.writer.as_ref(),
            refreshed: &self.refreshed,
            pending: &|choice| self.provider_pending(Act::Chose(choice)),
            model_name: &|agent, model| held.models.name(held.on, agent, model),
        };
        if indexing {
            return settings::providers(&page, fit);
        }
        if let Some(Detail::Host(machine)) = self.visible_detail(held)
            && let Some(host) = page.hosts.iter().find(|host| host.machine == machine)
        {
            let mut lines = vec![Line::Heading("Agents".into())];
            lines.extend(page.switches(host, fit));
            let options = page.options(host, fit);
            if !options.is_empty() {
                lines.push(Line::Heading("Preferences".into()));
                lines.extend(options);
            }
            return lines;
        }
        page.hosts.iter().map(|host| Detail::Host(host.machine).row(&host.name, host.summary())).collect()
    }
}
